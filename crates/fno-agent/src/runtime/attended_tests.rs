use super::*;
use serde_json::json;

#[test]
fn typed_turn_age_reads_the_person_and_skips_the_machines() {
    let dir = tempfile::tempdir().unwrap();
    let now = crate::daemon::now_epoch_secs();
    let ts = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let path = dir.path().join("s1.jsonl");
    std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n",
                json!({"type":"user","timestamp":ts(60),"message":{"role":"user","content":"[cache-keepalive] Ping 1/4"}}),
                json!({"type":"user","timestamp":ts(30),"message":{"role":"user","content":"<fno_mail from=\"a\" to=\"b\" id=\"m\">run the sweep</fno_mail>"}}),
                json!({"type":"user","timestamp":ts(120),"message":{"role":"user","content":"keep the notes coming"}}),
            ),
        )
        .unwrap();
    let bus = BusIndex::empty();
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "s1", now, None, None),
        Some(120),
        "the newest TYPED turn decides; the keepalive and the mail never hold"
    );
    assert_eq!(
        newest_typed_turn_age_s(&[], &bus, "s1", now, None, None),
        None
    );
    let machine_only = dir.path().join("s2.jsonl");
    std::fs::write(
            &machine_only,
            format!(
                "{}\n",
                json!({"type":"user","timestamp":ts(10),"message":{"role":"user","content":"[cache-keepalive] Ping 2/4"}}),
            ),
        )
        .unwrap();
    assert_eq!(
        newest_typed_turn_age_s(&[machine_only], &bus, "s2", now, None, None),
        None,
        "machine-only transcript: nothing testifies"
    );
    // The append-only short-circuit: a file quiet past the window is
    // skipped even when its rows carry an in-window stamp.
    let aged = dir.path().join("s3.jsonl");
    std::fs::write(
            &aged,
            format!(
                "{}\n",
                json!({"type":"user","timestamp":ts(120),"message":{"role":"user","content":"typing now"}})
            ),
        )
        .unwrap();
    let old =
        std::time::SystemTime::now() - std::time::Duration::from_secs(WINDOW_SECS as u64 + 600);
    std::fs::File::options()
        .write(true)
        .open(&aged)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();
    assert_eq!(
        newest_typed_turn_age_s(&[aged], &bus, "s3", now, None, None),
        None,
        "a file quiet past the window is skipped"
    );
}

#[test]
fn the_spawn_seed_command_never_holds_but_another_command_still_does() {
    let dir = tempfile::tempdir().unwrap();
    let now = crate::daemon::now_epoch_secs();
    let ts = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    // A spawn seeded with a slash command renders one user turn of
    // claude command XML, the args swallowing the brevity block that
    // trailed the payload.
    let seed = "/fno:target 42\n\n<fno_relay_compression>\nkeep it short\n</fno_relay_compression>";
    let rendered = format!(
        "{}\n",
        json!({"type":"user","timestamp":ts(60),"message":{"role":"user","content":
                "<command-message>fno:target</command-message>\n<command-name>/fno:target</command-name>\n<command-args>42\n\n<fno_relay_compression>\nkeep it short\n</fno_relay_compression>"}})
    );
    let path = dir.path().join("seeded.jsonl");
    std::fs::write(&path, &rendered).unwrap();
    let bus = BusIndex::empty();
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "w", now, Some(seed), None),
        None,
        "the recorded seed's own command turn is the machine's, never a person"
    );
    // The brevity trailer marks machine input on its own, seed or not:
    // no person types it, so the command turn is never a person's.
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "w", now, None, None),
        None,
        "a turn carrying the relay-compression trailer is machine input without a seed too"
    );
    // A raw (unrendered) single-line transcript row matches by exact
    // text: a bare command is the one shape that classifies
    // CommandInvocation on a harness that logs the prompt verbatim.
    let raw_path = dir.path().join("raw.jsonl");
    std::fs::write(
            &raw_path,
            format!(
                "{}\n",
                json!({"type":"user","timestamp":ts(45),"message":{"role":"user","content":"/fno:target 42"}})
            ),
        )
        .unwrap();
    assert_eq!(
        newest_typed_turn_age_s(&[raw_path], &bus, "w", now, Some("/fno:target 42"), None),
        None,
        "the raw seed row is the same machine turn"
    );
    // A DIFFERENT command a person typed later still holds the row.
    let person_path = dir.path().join("person.jsonl");
    std::fs::write(
            &person_path,
            format!(
                "{}\n{}\n",
                rendered.trim_end(),
                json!({"type":"user","timestamp":ts(30),"message":{"role":"user","content":"<command-message>fno:review</command-message>\n<command-name>/fno:review</command-name>\n<command-args>medium</command-args>"}})
            ),
        )
        .unwrap();
    assert_eq!(
        newest_typed_turn_age_s(&[person_path], &bus, "w", now, Some(seed), None),
        Some(30),
        "a hand-run command that is not the seed still counts as the operator"
    );
}

#[test]
fn a_prose_seed_never_holds_once_the_row_records_it() {
    // A thread worker seeded with a prose brief classifies Unknown, not
    // CommandInvocation: the exemption must ride the recorded payload's
    // exact match, not the classified kind. Unrecorded, the same turn
    // keeps today's hold - the honest residual for a row that cannot
    // prove which turns were the machine's.
    let dir = tempfile::tempdir().unwrap();
    let now = crate::daemon::now_epoch_secs();
    let ts = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let seed = "Build the node from its details in one PR; report when blocked.";
    let path = dir.path().join("seeded.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"type":"user","timestamp":ts(60),"message":{"role":"user","content":seed}})
        ),
    )
    .unwrap();
    let bus = BusIndex::empty();
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "w", now, Some(seed), None),
        None,
        "the recorded prose seed is the machine's own turn"
    );
    assert_eq!(
        newest_typed_turn_age_s(&[path], &bus, "w", now, None, None),
        Some(60),
        "with no recorded seed the prose turn still holds"
    );
}

#[test]
fn a_spawned_row_holds_only_for_a_witnessed_submit() {
    // A footnote-minted row whose recorded seed does not match its first turn
    // (a lead's spawn payload, enriched after the row was written) must not
    // read as attended. A person typing at the same row leaves an
    // operator_submit, and that turn holds.
    let dir = tempfile::tempdir().unwrap();
    let now = crate::daemon::now_epoch_secs();
    let ts = |age: i64| {
        chrono::DateTime::from_timestamp(now - age, 0)
            .unwrap()
            .to_rfc3339()
    };
    let path = dir.path().join("spawned.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"type":"user","timestamp":ts(60),"message":{"role":"user","content":"Stop the idle think row on x-ca58."}})
        ),
    )
    .unwrap();
    let journal = dir.path().join("events.jsonl");
    std::fs::write(&journal, "").unwrap();
    let bus = BusIndex::empty();
    let seed = Some("a different recorded seed");
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "w", now, seed, Some(&journal)),
        None,
        "no operator_submit: the spawn payload is the machine's turn"
    );
    assert_eq!(
        newest_typed_turn_age_s(&[path.clone()], &bus, "w", now, seed, None),
        Some(60),
        "a row started by hand keeps the unwitnessed read"
    );
    let submit = json!({
        "ts": ts(60),
        "type": "operator_submit",
        "source": "daemon",
        "data": {
            "mux_session": "main", "pane": 7, "via": "pane",
            "submit_ms": (now - 61) * 1000, "resolution": "ok",
            "harness_session": "w",
        }
    });
    std::fs::write(&journal, format!("{submit}\n")).unwrap();
    assert_eq!(
        newest_typed_turn_age_s(&[path], &bus, "w", now, seed, Some(&journal)),
        Some(60),
        "a witnessed Enter makes the turn a person's"
    );
}
