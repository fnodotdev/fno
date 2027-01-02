use super::*;
use serde_json::json;

fn row(type_: &str, text: &str, ts: &str) -> String {
    json!({
            "type": type_,
            "timestamp": ts,
            "message": {"role": if type_ == "assistant" { "assistant" } else { "user" }, "content": text},
        })
        .to_string()
}

fn tool_result_row() -> String {
    json!({
        "type": "user",
        "timestamp": "2026-10-27T00:00:02Z",
        "message": {"role": "user", "content": [{"type": "tool_result", "content": "ok"}]},
    })
    .to_string()
}

fn meta_row() -> String {
    json!({
        "type": "user",
        "isMeta": true,
        "timestamp": "2026-10-27T00:00:03Z",
        "message": {"role": "user", "content": "Stop hook feedback: allowed"},
    })
    .to_string()
}

fn queued_row(prompt: &str, ts: &str) -> String {
    json!({
        "type": "attachment",
        "timestamp": ts,
        "attachment": {
            "type": "queued_command",
            "prompt": prompt,
            "origin": {"kind": "human"},
            "humanTurn": true,
        },
    })
    .to_string()
}

fn hook_attachment_row() -> String {
    json!({
        "type": "attachment",
        "timestamp": "2026-10-27T00:00:04Z",
        "attachment": {"type": "hook_context", "context": "mail digest"},
    })
    .to_string()
}

fn assistant_row(text: &str, ts: &str) -> String {
    row("assistant", text, ts)
}

/// The walk scenario the node asks about: a typed question with its
/// reply (tool results keep the span open), a machine row and a
/// delivered mail that close the span, and a second typed turn after it.
#[test]
fn typed_reply_machine_close_and_a_second_item() {
    let raw = [
        row("user", "why did the gate refuse?", "2026-10-27T00:00:00Z"),
        assistant_row("Because the base was stale.", "2026-10-27T00:00:01Z"),
        tool_result_row(),
        assistant_row("I merged main into the branch.", "2026-10-27T00:00:02.5Z"),
        meta_row(),
        assistant_row("Acked the hook.", "2026-10-27T00:00:05Z"),
        // Mail delivered into the pane, no bus row to join: its header
        // marks it as another agent's, so it opens no item.
        row(
            "user",
            "`@tomas · fmail-0123456789ab`\nRun your check-in now.",
            "2026-10-27T00:00:06Z",
        ),
        assistant_row("Checked in.", "2026-10-27T00:00:07Z"),
        row(
            "user",
            "2 held messages · sent 17:32 to 17:41 · held 32m",
            "2026-10-27T00:00:08Z",
        ),
        // A typed line with queued mail merged after it keeps only the
        // typed words.
        row(
            "user",
            "ship it then `@ines · fmail-0123456789ac`\nFrom ines.",
            "2026-10-27T00:00:09Z",
        ),
        assistant_row("Opening the PR.", "2026-10-27T00:00:10Z"),
    ]
    .join("\n");
    let items = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns()).items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].typed_text, "why did the gate refuse?");
    assert_eq!(
        items[0].reply_text,
        "Because the base was stale.\n\nI merged main into the branch."
    );
    assert_eq!(items[1].typed_text, "ship it then");
    assert_eq!(items[1].reply_text, "Opening the PR.");
}

/// The OneLine lane (a paneless claude session) types mail as ONE
/// physical line: header, one space, body. It must read as delivered
/// mail - no typed item, no ask row - like the two-line law form does.
#[test]
fn a_one_line_lane_mail_opens_no_item() {
    let raw = [
        row(
            "user",
            "`@fno-lead-wake · fmail-2707317efcfb` no check-in · the beat is 55m",
            "2026-10-27T00:00:00Z",
        ),
        assistant_row("Beating on.", "2026-10-27T00:00:01Z"),
        row("user", "now my own ask", "2026-10-27T00:00:02Z"),
    ]
    .join("\n");
    let items = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns()).items;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items.first().map(|item| item.typed_text.as_str()),
        Some("now my own ask")
    );
}

/// A human queued command opens its own item; a pasted bus row closes
/// instead of opening; a hook attachment neither opens nor closes, so
/// the reply after it stays with its turn.
#[test]
fn queued_opens_relay_closes_attachment_never_opens() {
    let bus_text = "`@worker · fmail-abc` status please";
    let bus_file =
        std::env::temp_dir().join(format!("you-threads-bus-{}.jsonl", std::process::id()));
    std::fs::write(
        &bus_file,
        json!({
            "id": "m1",
            "ts": "2026-10-27T00:00:00Z",
            "body": bus_text,
            "meta": {"to_session": "sess"},
        })
        .to_string(),
    )
    .expect("write bus fixture");
    let bus = BusIndex::load(&bus_file);
    let _ = std::fs::remove_file(&bus_file);
    let raw = [
        row("user", "before the digest", "2026-10-27T00:00:00Z"),
        hook_attachment_row(),
        queued_row("and the second thing", "2026-10-27T00:00:03Z"),
        hook_attachment_row(),
        assistant_row("Answering both.", "2026-10-27T00:00:06Z"),
        queued_row(bus_text, "2026-10-27T00:00:07Z"),
        assistant_row("Relay ack text.", "2026-10-27T00:00:08Z"),
    ]
    .join("\n");
    let items = walk(&raw, 0, 0, &bus, "sess", None, &no_spawns()).items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].typed_text, "before the digest");
    assert_eq!(items[0].reply_text, "");
    assert_eq!(items[1].typed_text, "and the second thing");
    assert_eq!(items[1].reply_text, "Answering both.");
}

/// A headless session's seed row is the machine's dispatch payload, and
/// rows that fail to parse are skipped without ending the walk.
#[test]
fn headless_seed_and_unparsable_rows() {
    let raw = [
        "{not json".to_string(),
        json!({"type": "user", "timestamp": "2026-10-27T00:00:00Z", "entrypoint": "sdk-ts",
                   "message": {"role": "user", "content": "implement node x-1"}})
        .to_string(),
        assistant_row("Starting.", "2026-10-27T00:00:01Z"),
        row("user", "still counts", "2026-10-27T00:00:02Z"),
        assistant_row("Answered.", "2026-10-27T00:00:03Z"),
    ]
    .join("\n");
    let items = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns()).items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].typed_text, "still counts");
    assert_eq!(items[0].reply_text, "Answered.");
}

fn temp_transcript(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("you-threads-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir.join(name)
}

/// Advance appends across runs and resumes the trailing item: the
/// second advance re-walks only from the open item's start and its
/// reply grows in place, never duplicating.
#[test]
fn advance_resumes_trailing_item_and_appends() {
    let file = temp_transcript("resume.jsonl");
    let part1 = [
        row("user", "first question", "2026-10-27T00:00:00Z"),
        assistant_row("First answer.", "2026-10-27T00:00:01Z"),
        row("user", "second question", "2026-10-27T00:00:02Z"),
    ]
    .join("\n");
    std::fs::write(&file, format!("{part1}\n")).expect("write part 1");
    let mut store = YouStore::open(PathBuf::from("/dev/null"), false);
    let items = store.advance(&file, "s1", &BusIndex::empty());
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].typed_text, "second question");
    assert_eq!(items[1].reply_text, "");

    let part2 = [
        assistant_row("Second answer part one.", "2026-10-27T00:00:03Z"),
        assistant_row("Part two.", "2026-10-27T00:00:04Z"),
        row("user", "third question", "2026-10-27T00:00:05Z"),
        assistant_row("Third answer.", "2026-10-27T00:00:06Z"),
    ]
    .join("\n");
    let mut text = std::fs::read_to_string(&file).expect("read");
    text.push_str(&part2);
    text.push('\n');
    std::fs::write(&file, &text).expect("write part 2");
    let items = store.advance(&file, "s1", &BusIndex::empty());
    assert_eq!(items.len(), 3);
    assert_eq!(items[1].reply_text, "Second answer part one.\n\nPart two.");
    assert_eq!(items[2].typed_text, "third question");

    // An unchanged transcript re-serves the cached items byte for byte.
    let again = store.advance(&file, "s1", &BusIndex::empty());
    assert_eq!(again, items);
    let _ = std::fs::remove_file(&file);
}

/// A transcript whose size and mtime still match its entry is served
/// without opening it, a run that changed nothing writes no store, and the
/// store keeps the transcript store's modes.
#[test]
fn unchanged_transcript_is_not_reopened_and_the_store_not_rewritten() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("unchanged.jsonl");
    std::fs::write(
        &file,
        format!("{}\n", row("user", "keep me", "2026-10-27T00:00:00Z")),
    )
    .expect("write");
    let cache = dir.path().join("intel").join("store.json");
    let mut store = YouStore::open(cache.clone(), true);
    let first = store.advance(&file, "s9", &BusIndex::empty());
    store.save();
    let mode = |p: &Path| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode(&cache), 0o600);
    assert_eq!(mode(cache.parent().expect("parent")), 0o700);

    let mut store = YouStore::open(cache.clone(), true);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let again = store.advance(&file, "s9", &BusIndex::empty());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    assert_eq!(
        again, first,
        "an unreadable unchanged file serves its cache"
    );
    std::fs::remove_file(&cache).expect("rm store");
    store.save();
    assert!(!cache.exists(), "an unchanged run rewrites nothing");
}

/// A shrunken or rewritten transcript fails the alive check and the
/// entry rebuilds from a full walk.
#[test]
fn shrunken_transcript_rebuilds_fresh() {
    let file = temp_transcript("shrink.jsonl");
    std::fs::write(
        &file,
        format!("{}\n", row("user", "gone soon", "2026-10-27T00:00:00Z")),
    )
    .expect("write big");
    let mut store = YouStore::open(PathBuf::from("/dev/null"), false);
    assert_eq!(store.advance(&file, "s2", &BusIndex::empty()).len(), 1);
    std::fs::write(
        &file,
        format!("{}\n", row("user", "fresh start", "2026-10-27T00:09:00Z")),
    )
    .expect("rewrite small");
    let items = store.advance(&file, "s2", &BusIndex::empty());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].typed_text, "fresh start");
    let _ = std::fs::remove_file(&file);
}

/// AC1: a claude typed turn with tool noise between its end_turn blocks
/// carries the row uuid as turn_id and the end_turn text as end_reply.
#[test]
fn ac1_claude_item_carries_turn_id_and_end_reply() {
    let uuid = "u-ac1-typed";
    let raw = [
            format!(
                "{}",
                json!({"type": "user", "uuid": uuid, "timestamp": "2026-10-27T00:00:00Z",
                       "message": {"role": "user", "content": "what landed in the gate fix?"}})
            ),
            json!({"type": "assistant", "timestamp": "2026-10-27T00:00:01Z",
                   "message": {"role": "assistant", "content": [{"type": "text", "text": "Reading the log."}]}})
                .to_string(),
            tool_result_row(),
            json!({"type": "assistant", "timestamp": "2026-10-27T00:00:02Z",
                   "message": {"role": "assistant", "stop_reason": "end_turn",
                               "content": [{"type": "text", "text": "Two commits: the pin and the gate."}]}})
                .to_string(),
            // A sidechain end_turn is another agent's work, never the reply.
            json!({"type": "assistant", "isSidechain": true, "timestamp": "2026-10-27T00:00:03Z",
                   "message": {"role": "assistant", "stop_reason": "end_turn",
                               "content": [{"type": "text", "text": "sidechain text"}]}})
                .to_string(),
        ]
        .join("\n");
    let out = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns());
    assert_eq!(out.items.len(), 1);
    let it = out.items.first().expect("one item");
    assert_eq!(it.turn_id, uuid);
    assert_eq!(it.end_reply, "Two commits: the pin and the gate.");
    // The reply_text keeps every visible block, unchanged for the paint.
    assert!(it.reply_text.contains("Reading the log."));
    assert!(it.reply_text.contains("Two commits: the pin and the gate."));
}

/// AC2: a codex rollout with a user message, commentary and a
/// final_answer opens one item whose end_reply is the final_answer text;
/// the commentary never reads as the end. The rollout's harness context
/// payload opens no item either: the machine's instructions block is
/// nobody's ask, and a real ask after it still opens.
#[test]
fn ac2_codex_pairs_final_answer_and_context_opens_nothing() {
    let payload_row = |role: &str, phase: Option<&str>, text: &str| {
        let mut p = json!({
            "type": "message",
            "role": role,
            "content": [{"type": "text", "text": text}],
        });
        if let Some(phase) = phase {
            p.as_object_mut()
                .expect("object payload")
                .insert("phase".into(), json!(phase));
        }
        json!({"timestamp": "2026-11-05T01:55:00Z", "type": "response_item",
                   "payload": p})
        .to_string()
    };
    let raw = [
        payload_row("user", None, "why did the codex leg refuse?"),
        payload_row(
            "assistant",
            Some("commentary"),
            "Checking the rollout shape.",
        ),
        payload_row(
            "assistant",
            Some("final_answer"),
            "The id sat at payload.id.",
        ),
    ]
    .join("\n");
    let out = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns());
    assert_eq!(out.items.len(), 1);
    // No uuid on codex rows: the derived digest folds the line index.
    let it = out.items.first().expect("one item");
    assert!(it.turn_id.starts_with("derived-"));
    assert_eq!(it.end_reply, "The id sat at payload.id.");
    assert_eq!(
        it.reply_text,
        "Checking the rollout shape.\n\nThe id sat at payload.id."
    );
    // The context shape: the instructions payload opens nothing, and the
    // real ask after it still pairs with its final answer.
    let raw = [
        payload_row(
            "user",
            None,
            "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nwork here\n</INSTRUCTIONS>",
        ),
        payload_row("assistant", None, "Understood the instructions."),
        payload_row("user", None, "status on the gate?"),
        payload_row("assistant", Some("final_answer"), "Green."),
    ]
    .join("\n");
    let out = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns());
    assert_eq!(
        out.items.len(),
        1,
        "only the real ask opens: {:?}",
        out.items
    );
    let it = out.items.first().expect("one item");
    assert_eq!(it.typed_text, "status on the gate?");
    assert_eq!(it.end_reply, "Green.");
}

/// A derived turn id survives a resume: the cached suffix walk folds the
/// opener's absolute line index from the tail, so the id matches the
/// full walk's for the same row.
#[test]
fn codex_derived_turn_id_survives_resume() {
    let payload_row = |role: &str, text: &str| {
        let mut payload = json!({"type": "message", "role": role,
                     "content": [{"type": "text", "text": text}]});
        if role == "assistant" {
            payload
                .as_object_mut()
                .expect("object payload")
                .insert("phase".into(), json!("final_answer"));
        }
        json!({"timestamp": "2026-11-05T02:00:00Z", "type": "response_item",
                   "payload": payload})
        .to_string()
    };
    let noise_row = || {
        json!({"timestamp": "2026-11-05T02:00:01Z", "type": "response_item",
                   "payload": {"type": "function_call", "name": "shell",
                               "arguments": "{}"}})
        .to_string()
    };
    let file = temp_transcript("codex-resume.jsonl");
    let part1 = (0..5)
        .map(|_| noise_row())
        .chain([payload_row("user", "first ask")])
        .collect::<Vec<_>>();
    std::fs::write(&file, part1.join("\n") + "\n").expect("write part 1");
    let mut store = YouStore::open(PathBuf::from("/dev/null"), false);
    let first = store.advance(&file, "cx", &BusIndex::empty());
    assert_eq!(first.len(), 1);
    let first_id = first.first().expect("one item").turn_id.clone();
    assert!(first_id.starts_with("derived-"));

    // The turn's reply lands; the resume re-walks from the opener and
    // must fold the same absolute row index.
    let part2 = [
        payload_row("assistant", "the answer"),
        payload_row("user", "second ask"),
    ]
    .join("\n");
    let mut text = std::fs::read_to_string(&file).expect("read");
    text.push_str(&part2);
    text.push('\n');
    std::fs::write(&file, &text).expect("write part 2");
    let second = store.advance(&file, "cx", &BusIndex::empty());
    assert_eq!(second.len(), 2);
    let second_first = second.first().expect("two items");
    assert_eq!(second_first.turn_id, first_id);
    assert_eq!(second_first.end_reply, "the answer");

    // A full walk over the same rows derives the same id: the queue's
    // ack join reads exactly this value.
    let full = walk(
        &std::fs::read_to_string(&file).expect("read"),
        0,
        0,
        &BusIndex::empty(),
        "cx",
        None,
        &no_spawns(),
    );
    assert_eq!(full.items.first().expect("one item").turn_id, first_id);
    let _ = std::fs::remove_file(&file);
}

/// AC3/AC4: the state rules - a deferral-only reply stays pending; the
/// same turn acked through the ledger reads acked.
#[test]
fn ac3_ac4_state_rules() {
    let mk = |reply: &str, end: &str| YouItem {
        ts: "2026-11-06T10:00:00Z".into(),
        typed_text: "status on the gate?".into(),
        reply_text: reply.into(),
        turn_id: "t-3".into(),
        end_reply: end.into(),
        gap: Vec::new(),
    };
    // AC3: a pure "queued" stub is a non-answer.
    let queued = mk("Queued; I will report when it lands.", "");
    assert_eq!(item_state(&queued, &Default::default()), "pending");
    // A deferral that carries findings is an answer.
    let substantive = mk("Looking into the 127s first; the pin needs a rebase.", "");
    assert_eq!(item_state(&substantive, &Default::default()), "answered");
    // An empty reply is pending.
    assert_eq!(item_state(&mk("", ""), &Default::default()), "pending");
    // AC4: the same turn in the session's ledger reads acked.
    let mut acked = std::collections::HashSet::new();
    acked.insert("t-3".to_string());
    assert_eq!(item_state(&queued, &acked), "acked");
    // The asks-you rule reads the end reply's last line only.
    let asks = item_json(&mk("x", "Opened PR 12.\n\nShould I merge it?"), &acked);
    assert_eq!(asks.pointer("/asks_you"), Some(&json!(true)));
    let asks = item_json(
        &mk("x", "Opened PR 12.\n\nShould I merge it?"),
        &Default::default(),
    );
    assert_eq!(asks.pointer("/state"), Some(&json!("answered")));
    let told = item_json(
        &mk("x", "Want it merged? I did.\nMerged as 805f4200."),
        &acked,
    );
    assert_eq!(told.pointer("/asks_you"), Some(&json!(false)));
    assert!(reply_asks_user("Which one, `a` or `b`?`"));
}

fn end_turn_row(text: &str, ts: &str) -> String {
    json!({
        "type": "assistant",
        "timestamp": ts,
        "message": {"role": "assistant", "content": text, "stop_reason": "end_turn"},
    })
    .to_string()
}

/// Worker mail between two typed turns lands on the first item's gap,
/// one entry per header; a task notification and a stop-hook row
/// close the span and record nothing.
#[test]
fn worker_mail_folds_into_the_gap_machinery_does_not() {
    let raw = [
            row("user", "how is the board?", "2026-11-21T00:00:00Z"),
            end_turn_row("Two PRs are red.", "2026-11-21T00:00:01Z"),
            row(
                "user",
                "`@atticus · fmail-0123456789ab`\nPR 12 merged. Main is green.",
                "2026-11-21T00:00:02Z",
            ),
            end_turn_row("Noted 12.", "2026-11-21T00:00:03Z"),
            queued_row(
                "`@atticus · fmail-0123456789ac` CI red on 13\n`@t-board · fmail-0123456789ad`\nNeeds a ruling.",
                "2026-11-21T00:00:04Z",
            ),
            row("user", "and the gate?", "2026-11-21T00:00:05Z"),
            end_turn_row("Green.", "2026-11-21T00:00:06Z"),
            row(
                "user",
                "<task-notification>build done</task-notification>",
                "2026-11-21T00:00:07Z",
            ),
            meta_row(),
            row("user", "thanks", "2026-11-21T00:00:08Z"),
        ]
        .join("\n");
    let out = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns());
    let [first, second, _] = out.items.as_slice() else {
        panic!("three items: {:?}", out.items);
    };
    let senders: Vec<&str> = first
        .gap
        .iter()
        .filter_map(|g| match g {
            GapEntry::Mail { sender, .. } => Some(sender.as_str()),
            GapEntry::LeadUpdate { .. } => None,
        })
        .collect();
    assert_eq!(senders, ["atticus", "atticus", "t-board"]);
    let [mail, update, glued, _] = first.gap.as_slice() else {
        panic!("four gap entries: {:?}", first.gap);
    };
    assert!(matches!(
        mail,
        GapEntry::Mail { msg_id, summary, .. }
            if msg_id == "fmail-0123456789ab" && summary.starts_with("PR 12 merged")
    ));
    assert!(matches!(
        update,
        GapEntry::LeadUpdate { text, .. } if text == "Noted 12."
    ));
    assert!(matches!(
        glued,
        GapEntry::Mail { summary, .. } if summary.starts_with("CI red on 13")
    ));
    assert_eq!(first.end_reply, "Two PRs are red.");
    assert!(second.gap.is_empty(), "{:?}", second.gap);
    assert!(out.lead_gap.is_empty());
}

/// A cached entry that ended on a closed item: the suffix's mail and
/// the lead's reply to it land on that cached item; no item is added.
#[test]
fn a_suffix_after_a_closed_item_lands_its_gap_on_the_cached_item() {
    let file = temp_transcript("gap-resume.jsonl");
    let part1 = [
        row("user", "start the review", "2026-11-21T00:00:00Z"),
        end_turn_row("Started.", "2026-11-21T00:00:01Z"),
        meta_row(),
    ]
    .join("\n");
    std::fs::write(&file, format!("{part1}\n")).expect("write part 1");
    let mut store = YouStore::open(PathBuf::from("/dev/null"), false);
    let items = store.advance(&file, "s1", &BusIndex::empty());
    assert!(matches!(items.as_slice(), [only] if only.gap.is_empty()));

    let part2 = [
        row(
            "user",
            "`@quill · fmail-aaaaaaaaaaaa` review posted",
            "2026-11-21T00:00:04Z",
        ),
        row(
            "user",
            "`@quill · fmail-aaaaaaaaaaab` one P2",
            "2026-11-21T00:00:05Z",
        ),
        end_turn_row("Fixing the P2.", "2026-11-21T00:00:06Z"),
    ]
    .join("\n");
    let mut text = std::fs::read_to_string(&file).expect("read");
    text.push_str(&part2);
    text.push('\n');
    std::fs::write(&file, &text).expect("write part 2");
    let items = store.advance(&file, "s1", &BusIndex::empty());
    let [cached] = items.as_slice() else {
        panic!("one item: {items:?}");
    };
    let kinds: Vec<&str> = cached
        .gap
        .iter()
        .map(|g| match g {
            GapEntry::Mail { .. } => "mail",
            GapEntry::LeadUpdate { .. } => "lead_update",
        })
        .collect();
    assert_eq!(kinds, ["mail", "mail", "lead_update"]);
    assert_eq!(store.gap_dropped("s1"), 0);
    let _ = std::fs::remove_file(&file);
}

/// The sessions fno has a part in; every other session is a person's own.
fn join(home: &Path, sids: &[&str]) {
    for sid in sids {
        crate::join_marker::write_marker(home, "claude", sid, "spawn").unwrap();
    }
}

/// AC5: asks_rows flattens two fixture sessions, pending rows first
/// even when the answered row is newer, newest first within each half.
#[test]
fn ac5_asks_rows_flatten_two_sessions_pending_first() {
    let dir = std::env::temp_dir().join(format!("you-threads-asks-{}-ac5", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let capture = dir.join("capture");
    std::fs::create_dir_all(&capture).unwrap();
    // Session A: an answered ask with the newer stamp.
    let ta = dir.join("a.jsonl");
    std::fs::write(
        &ta,
        [
            row("user", "ship the asks view", "2026-11-06T10:00:00Z"),
            assistant_row("Shipped; the PR is open.", "2026-10-27T00:00:01Z"),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    // Session B: a pending ask with the older stamp; it still heads the
    // list.
    let tb = dir.join("b.jsonl");
    std::fs::write(
        &tb,
        row("user", "status on the gate?", "2026-11-06T09:00:00Z") + "\n",
    )
    .unwrap();
    // Session own: a person's own conversation. With the switch off neither
    // reach opens it, so none of its words land in a row or a cache.
    let own = dir.join("own.jsonl");
    let own_row = row("user", "my own private ask", "2026-11-06T11:00:00Z") + "\n";
    std::fs::write(&own, &own_row).unwrap();
    join(&dir.join("home"), &["sess-a", "sess-b", "sess-c", "sess-d"]);
    for (sid, path) in [
        ("sess-a", ta.display().to_string()),
        ("sess-b", tb.display().to_string()),
        ("sess-own", own.display().to_string()),
    ] {
        std::fs::write(
            capture.join(format!("{sid}.scan.json")),
            json!({"transcript": path, "offset": 0}).to_string(),
        )
        .unwrap();
    }
    // The window reads mtimes; fresh temp files qualify.
    let registry: Vec<Value> = Vec::new();
    let inputs = YouInputs {
        registry: &registry,
        projects_dir: dir.join("projects"),
        home_root: dir.join("home"),
        cache_path: dir.join("you-cache.json"),
        capture_dir: capture.clone(),
    };
    let rows = asks_rows(&inputs);
    assert_eq!(rows.len(), 2, "one ask per session: {rows:?}");
    let pending = rows.first().expect("two rows");
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["session_id"], "sess-b");
    let answered = rows.get(1).expect("two rows");
    assert_eq!(answered["state"], "answered");
    assert_eq!(answered["session_id"], "sess-a");
    // The `--since` reach: project-dir transcripts past the window, items
    // before the date dropped, `-private-` fixture dirs skipped, oldest
    // first.
    let proj = dir.join("projects").join("-Users-me-repo");
    let fixture = dir.join("projects").join("-private-tmp-eval");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&fixture).unwrap();
    std::fs::write(
        proj.join("sess-c.jsonl"),
        [
            row("user", "too old to count", "2026-08-15T23:00:00Z"),
            row("user", "add the TUI row too", "2026-08-20T10:00:00Z"),
            row("user", "and the mux row", "2026-08-17T10:00:00Z"),
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    std::fs::write(proj.join("sess-own.jsonl"), &own_row).unwrap();
    std::fs::write(
        fixture.join("sess-d.jsonl"),
        row("user", "scripted eval turn", "2026-08-20T10:00:00Z") + "\n",
    )
    .unwrap();
    let since = asks_since(
        &inputs,
        &dir.join("codex"),
        &dir.join("reach.json"),
        "2026-08-16",
        0,
    );
    let typed: Vec<&str> = since
        .iter()
        .filter_map(|r| r["typed_text"].as_str())
        .collect();
    assert_eq!(typed, ["and the mux row", "add the TUI row too"]);
    assert_eq!(
        since.first().and_then(|r| r["project"].as_str()),
        Some("-Users-me-repo")
    );
    for cache in ["you-cache.json", "reach.json"] {
        let kept = std::fs::read_to_string(dir.join(cache)).unwrap();
        assert!(!kept.contains("my own private ask"), "{cache}: {kept}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The requests reach caches its walk: a second read re-walks only the
/// transcript that grew, from its stored offset, and keeps the other
/// entry as it was. A cache from an older reader version is discarded.
#[test]
fn the_reach_cache_rereads_only_a_grown_transcript_and_drops_an_old_version() {
    let dir = std::env::temp_dir().join(format!("you-threads-reach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let proj = dir.join("projects").join("-Users-me-repo");
    std::fs::create_dir_all(&proj).unwrap();
    let cache = dir.join("intel").join("requests-walk.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    // An old-version cache holding a turn no transcript has.
    std::fs::write(
        &cache,
        json!({"version": YOU_CACHE_VERSION - 1, "entries": {"s-a": {
                "offset": 0, "head_sha": "", "head_len": 0, "open": null,
                "items": [{"ts": "2026-11-02T00:00:00Z", "typed_text": "a stale ghost ask",
                           "reply_text": "", "turn_id": "ghost", "end_reply": ""}]}}})
        .to_string(),
    )
    .unwrap();
    let first = row("user", "ship the requests view", "2026-11-02T10:00:00Z") + "\n";
    std::fs::write(proj.join("s-a.jsonl"), &first).unwrap();
    std::fs::write(
        proj.join("s-b.jsonl"),
        row("user", "and the mux board", "2026-11-02T11:00:00Z") + "\n",
    )
    .unwrap();
    let registry: Vec<Value> = Vec::new();
    let inputs = YouInputs {
        registry: &registry,
        projects_dir: dir.join("projects"),
        home_root: dir.join("home"),
        cache_path: dir.join("you-cache.json"),
        capture_dir: dir.join("capture"),
    };
    join(&dir.join("home"), &["s-a", "s-b"]);
    let codex = dir.join("codex");
    let texts =
        |turns: &[AskTurn]| -> Vec<String> { turns.iter().map(|t| t.typed_text.clone()).collect() };
    let once = ask_turns_since(&inputs, &codex, &cache, "2026-11-01", 0);
    assert_eq!(
        texts(&once),
        ["ship the requests view", "and the mux board"],
        "the old-version ghost is dropped"
    );
    let offsets = || -> BTreeMap<String, u64> {
        let doc: YouCache =
            serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
        doc.entries
            .iter()
            .map(|(k, e)| (k.clone(), e.offset))
            .collect()
    };
    let before = offsets();
    std::fs::write(
        proj.join("s-a.jsonl"),
        first.clone() + &row("user", "and count the repeats", "2026-11-02T12:00:00Z") + "\n",
    )
    .unwrap();
    let twice = ask_turns_since(&inputs, &codex, &cache, "2026-11-01", 0);
    assert_eq!(
        texts(&twice),
        [
            "ship the requests view",
            "and the mux board",
            "and count the repeats"
        ]
    );
    let after = offsets();
    assert_eq!(after.get("s-b"), before.get("s-b"), "s-b did not grow");
    assert!(after.get("s-a") > before.get("s-a"), "s-a advanced");
    let _ = std::fs::remove_dir_all(&dir);
}

fn no_spawns() -> HashSet<String> {
    HashSet::new()
}

/// A session the spawn registry names with a parent edge seeds its first
/// user row: the lead's dispatch prompt opens no item, and a later
/// genuine typed turn in the same session still opens one. A session
/// with no parent edge keeps its first turn.
#[test]
fn spawned_session_first_dispatch_prompt_opens_no_item() {
    let raw = [
        row(
            "user",
            "Run the slash command /fno:target x-9 now. Deliverable: a green PR.",
            "2026-10-27T00:00:00Z",
        ),
        assistant_row("On it.", "2026-10-27T00:00:01Z"),
        row("user", "and the second thing", "2026-10-27T00:00:02Z"),
        assistant_row("Answered.", "2026-10-27T00:00:03Z"),
    ]
    .join("\n");
    let spawned: HashSet<String> = ["spawned-sid".to_string()].into_iter().collect();
    let items = walk(
        &raw,
        0,
        0,
        &BusIndex::empty(),
        "spawned-sid",
        None,
        &spawned,
    )
    .items;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items.first().expect("one item").typed_text,
        "and the second thing"
    );
    let items = walk(
        &raw,
        0,
        0,
        &BusIndex::empty(),
        "plain-sid",
        None,
        &no_spawns(),
    )
    .items;
    assert_eq!(items.len(), 2);
    assert_eq!(
        items.first().expect("one item").typed_text,
        "Run the slash command /fno:target x-9 now. Deliverable: a green PR."
    );
}

/// A resumed walk never re-seeds: the trailing item of a spawned session
/// survives the suffix walk and its reply grows in place.
#[test]
fn spawned_session_resume_keeps_its_tail() {
    let file = temp_transcript("spawned-resume.jsonl");
    let part1 = [
        row(
            "user",
            "Run the slash command /fno:target x-9 now.",
            "2026-10-27T00:00:00Z",
        ),
        assistant_row("On it.", "2026-10-27T00:00:01Z"),
        row("user", "second question", "2026-10-27T00:00:02Z"),
    ]
    .join("\n");
    std::fs::write(&file, format!("{part1}\n")).expect("write part 1");
    let mut store = YouStore::open(PathBuf::from("/dev/null"), false);
    let spawned: HashSet<String> = ["s1".to_string()].into_iter().collect();
    store.with_spawned(spawned);
    let items = store.advance(&file, "s1", &BusIndex::empty());
    assert_eq!(items.len(), 1);
    assert_eq!(
        items.first().expect("one item").typed_text,
        "second question"
    );

    let mut text = std::fs::read_to_string(&file).expect("read");
    text.push_str(&assistant_row("Second answer.", "2026-10-27T00:00:03Z"));
    text.push('\n');
    std::fs::write(&file, &text).expect("write part 2");
    let items = store.advance(&file, "s1", &BusIndex::empty());
    assert_eq!(items.len(), 1);
    let tail = items.first().expect("one item");
    assert_eq!(tail.typed_text, "second question");
    assert_eq!(tail.reply_text, "Second answer.");
    let _ = std::fs::remove_file(&file);
}

/// A daemon restart notice is machine input: it opens no item, closes
/// the open span, and the reply written after it joins no item.
#[test]
fn daemon_restart_notice_opens_no_item() {
    let raw = [
        row("user", "before the notice", "2026-10-27T00:00:00Z"),
        assistant_row("Working.", "2026-10-27T00:00:01Z"),
        row(
            "user",
            "The claude daemon restarted to fix DNS. Continue your work from where you stopped.",
            "2026-10-27T00:00:02Z",
        ),
        assistant_row("Continuing.", "2026-10-27T00:00:03Z"),
        row("user", "and a real ask", "2026-10-27T00:00:04Z"),
        assistant_row("Answered.", "2026-10-27T00:00:05Z"),
    ]
    .join("\n");
    let items = walk(&raw, 0, 0, &BusIndex::empty(), "sess", None, &no_spawns()).items;
    assert_eq!(items.len(), 2);
    let before = items.first().expect("one item");
    assert_eq!(before.typed_text, "before the notice");
    assert_eq!(before.reply_text, "Working.");
    let real = items.get(1).expect("second item");
    assert_eq!(real.typed_text, "and a real ask");
    assert_eq!(real.reply_text, "Answered.");
}

/// A chat moved from another machine keeps its log under the old folder
/// name, so the registry cwd names a folder that is not there.
#[test]
fn a_moved_chat_is_found_by_its_id() {
    let dir = std::env::temp_dir().join(format!("you-threads-moved-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let old = dir.join("projects").join("-Users-other-repo");
    std::fs::create_dir_all(&old).unwrap();
    let sid = "0a1b2c3d-1111-2222-3333-444455556666";
    std::fs::write(
        old.join(format!("{sid}.jsonl")),
        row("user", "typed after the move", "2026-11-06T10:00:00Z") + "\n",
    )
    .unwrap();
    join(&dir.join("home"), &[sid]);
    let registry = vec![json!({
        "harness": "claude", "harness_session_id": sid,
        "cwd": "/Users/me/repo", "name": "moved"
    })];
    let inputs = YouInputs {
        registry: &registry,
        projects_dir: dir.join("projects"),
        home_root: dir.join("home"),
        cache_path: dir.join("you-cache.json"),
        capture_dir: dir.join("capture"),
    };
    let rows = asks_rows(&inputs);
    let typed: Vec<&str> = rows
        .iter()
        .filter_map(|r| r["typed_text"].as_str())
        .collect();
    assert_eq!(typed, ["typed after the move"]);
    let _ = std::fs::remove_dir_all(&dir);
}
