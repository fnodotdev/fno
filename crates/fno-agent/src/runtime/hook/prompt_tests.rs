use super::*;

fn item(title: &str, kind: &str, asker: &str) -> Value {
    json!({"kind": kind, "title": title, "asker": {"handle": asker}, "ready": true})
}

#[test]
fn ac12_hp_block_lists_items_with_a_count() {
    let items = vec![
        item("Which reading?", "question", "lead-fno-g6"),
        item("Publish the crate", "pin", "worker-2"),
        item("ship tonight", "mine", ""),
    ];
    let text = render_block(&items);
    assert!(text.contains("Waiting on you (3)"));
    assert!(text.contains("- question: Which reading? (from lead-fno-g6)"));
    assert!(text.contains("- pin: Publish the crate (from worker-2)"));
    assert!(text.contains("- mine: ship tonight"));
    let numbered = render_block(&[serde_json::json!(
        {"kind": "question", "title": "Pick", "number": "Q87"}
    )]);
    assert!(numbered.contains("- Q87 question: Pick"), "{numbered}");
}

#[test]
fn waiting_on_you_lines_end_with_the_probe_last_check() {
    let checked_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
        - 180;
    let items = vec![
        json!({
            "kind": "question", "title": "Approve release run 42700851689?",
            "ready": true, "asker": {"handle": "lead"},
            "probe": {"kind": "run", "target": "42700851689",
                "baseline": "waiting", "state": "waiting",
                "evidence": "", "checked_at": checked_at},
        }),
        item("Publish the crate", "pin", "worker-2"),
    ];
    let block = render_block(&items);
    assert!(
        block
            .lines()
            .any(|l| l.ends_with("(checked 3m ago: run 42700851689 waiting)")),
        "{block}"
    );
    assert!(
        block
            .lines()
            .any(|l| l.ends_with("(not machine-checkable)")),
        "{block}"
    );
}

/// A mail-tagged payload returns before the arm call (the skip lives in
/// `run`); the same payload must not arm through `conversation_prompt`
/// either. Drives the env-pinned harness the mail-hold tests use.
#[test]
fn a_mail_tagged_prompt_arms_nothing() {
    const SID: &str = "cccccccc-1111-2222-3333-444455556666";
    crate::mail_hold::tests::with_hold_env(|dir| {
        crate::mail_hold::tests::write_registry(
            dir,
            serde_json::json!([crate::mail_hold::tests::registry_row("worker", SID)]),
        );
        crate::mail_hold::tests::witness_row(SID, chrono::Utc::now().timestamp_millis() - 1_000);
        let mail = "<fno_mail from=\"x\">hello</fno_mail>";
        crate::mail_hold::conversation_prompt(SID, mail);
        assert!(
            !dir.join("db/mail/mail-hold")
                .join(format!("{SID}.json"))
                .exists(),
            "a mail-tagged prompt never arms the conversation hold"
        );
        // The header-framed shape reads injected the same way.
        let header_mail = "`@folio · msg-1 · hello`\nhello body";
        crate::mail_hold::conversation_prompt(SID, header_mail);
        assert!(
            !dir.join("db/mail/mail-hold")
                .join(format!("{SID}.json"))
                .exists(),
            "a header-framed prompt never arms the conversation hold"
        );
    });
}
fn q(id: &str, created: &str) -> Value {
    json!({"id": id, "kind": "question", "title": id, "ready": true,
            "created_at": created, "deadline": "2026-11-13T00:00:00Z"})
}

fn at(ts: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(ts)
        .unwrap()
        .timestamp()
}

#[test]
fn a_question_shown_once_is_not_listed_again_in_any_session() {
    let items = vec![
        q("q-1", "2026-11-12T00:00:00Z"),
        q("q-2", "2026-11-12T00:00:00Z"),
        q("q-3", "2026-11-12T00:00:00Z"),
    ];
    let now = at("2026-11-13T06:00:00Z");
    let (first, record) = select_new(&items, &HashMap::new(), now);
    assert_eq!(first.len(), 3);
    // The next turn, in any lead session, reads the same one record.
    let (second, _) = select_new(&items, &record, now + 60);
    assert!(second.is_empty(), "{second:?}");
    assert!(standing_line(3).contains("3 questions sit on your list"));
    // A later 24h window is news again, once.
    let (window, record) = select_new(&items, &record, now + 86_400);
    assert_eq!(window.len(), 3);
    assert!(select_new(&items, &record, now + 86_460).0.is_empty());
}

#[test]
fn a_snoozed_question_never_lists_and_a_corrupt_record_reads_empty() {
    let snoozed = json!({"id": "q-s", "kind": "question", "ready": true,
            "created_at": "2026-11-12T00:00:00Z", "deadline": "2026-11-13T00:00:00Z",
            "snoozed_until": "2026-11-20T09:00:00Z"});
    let (fresh, record) = select_new(&[snoozed], &HashMap::new(), at("2026-11-14T00:00:00Z"));
    assert!(fresh.is_empty() && record.is_empty());
    assert!(parse_seen("{not json").is_empty());
}

#[test]
fn the_return_block_names_the_one_question_that_blocks_most() {
    let ask = |node: &str, number: &str, created: &str| {
        serde_json::json!({"kind": "question", "node": node, "number": number,
                           "title": "Which?", "created_at": created})
    };
    let items = [
        ask("x-low", "Q1", "2026-12-31T00:00:00Z"),
        ask("x-top", "Q3", "2027-01-01T02:00:00Z"),
        ask("x-top", "Q2", "2027-01-01T01:00:00Z"),
        ask("x-other", "Q4", "2026-12-01T00:00:00Z"),
    ];
    let scope = ["x-low", "x-top"].map(str::to_string).into_iter().collect();
    let priorities = [("x-low", "p2"), ("x-top", "p0"), ("x-other", "p0")]
        .map(|(n, p)| (n.to_string(), p.to_string()))
        .into_iter()
        .collect();
    assert_eq!(
        blocking_question(&items, &scope, &priorities).as_deref(),
        Some("Q2: Which?")
    );
}
