use super::*;
use crate::law_match::LawRow;

fn tmp_home(tag: &str) -> AgentsHome {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-qintake-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // Mirror the prod shape (<home>/.fno/agents): questions_path reads
    // root.parent(), and a home rooted at p itself would land the index
    // in the shared temp dir.
    let home = AgentsHome::at(&p.join(".fno").join("agents"));
    home.ensure_root().unwrap();
    home
}

fn tmp_root(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "fno-agent-qintake-root-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn req(question: &str, root: &Path) -> IntakeRequest {
    IntakeRequest {
        permission_hold: false,
        question: question.to_string(),
        template: false,
        ask: None,
        options: vec![],
        blocks: vec![],
        node: None,
        subject: None,
        audience: None,
        why: None,
        job: Vec::new(),
        session_id: Some("s1".to_string()),
        harness: None,
        cwd: Some("/repo/fno".to_string()),
        asker: Some("worker-1".to_string()),
        laws: vec![],
        rung: None,
        storage_root: root.to_path_buf(),
        index_path: None,
        journal_path: None,
        display_name: None,
        render_cap: None,
        op: None,
        event: None,
        images: Vec::new(),
        screens_dir: None,
    }
}

/// A pin's text: one action, plus the two sections every board card
/// carries (why it blocks, what was not thought through).
fn pin(question: &str) -> String {
    format!(
        "{question}\n\n## Blocked because\nthe lane waits on this action\n\n\
         ## Not thought through\nnone\n"
    )
}

fn journal_text(root: &Path) -> String {
    // Writes commit to the store beside the journal; the raw file is
    // never appended, so tests read committed rows.
    crate::events::committed_journal_text(&crate::paths::project_journal(root))
}

const QUESTION_FILE: &str = "\
---
recommend: 1
---

Is a net-zero Python repair legal with no grant?

## Options
1. Yes, net zero or less needs no grant.
    What happens next: unblocks four fixes today
2. Stay strict.
    What happens next: every Python fix waits on a grant

## Blocked because
the reconcile fix and the merge_close fix are both Python edits

## Why these options
the three readings leads have acted on

## Downside
a repair can hide a feature

## Recommendation
Option 1, the narrowest door: every later fix needs it.

## Not thought through
whether a net-zero move between files counts

## Reversible
costly

## Cost if wrong
the push allowance drops to 0

## Meanwhile
stops
";

#[test]
fn ac7_hp_question_file_records_context_and_object_options() {
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let home = tmp_home("hp");
    let root = tmp_root("hp");
    let mut r = req(QUESTION_FILE, &root);
    r.node = Some("x-aaaa".to_string());
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 0, "lines: {:?}", answer.lines);
    let qid = answer.qid.clone().unwrap();
    assert!(crate::numbers::is_label_key(&qid), "{qid}");

    let row: Value = journal_text(&root)
        .lines()
        .last()
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    let data = row.get("data").unwrap();
    assert_eq!(
        data.get("question").and_then(Value::as_str),
        Some("Is a net-zero Python repair legal with no grant?")
    );
    let options = data.get("options").and_then(Value::as_array).unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(
        options[0].get("next").and_then(Value::as_str),
        Some("unblocks four fixes today")
    );
    let ctx = data.get("context").unwrap();
    for key in [
        "blocked_because",
        "options_rationale",
        "recommendation",
        "unknowns",
        "reversible",
        "cost_if_wrong",
        "meanwhile",
    ] {
        assert!(ctx.get(key).is_some(), "context missing {key}");
    }
    assert_eq!(
        ctx.get("recommendation")
            .and_then(|r| r.get("option"))
            .and_then(Value::as_u64),
        Some(1)
    );
    // The index row landed too, with the same person stamp.
    let index = crate::event_store::journal_text(&questions_path(&home), &["operator_question"]);
    assert!(index.contains(&qid));
    let person = data.get("person").and_then(Value::as_str).unwrap();
    assert!(
        index.contains(&format!("\"person\":{}", json!(person))),
        "{index}"
    );
    assert_eq!(answer.position, Some(1));
    assert_eq!(answer.total, Some(1));
}

#[test]
fn the_ask_stamps_the_asker_harness_into_context_and_origin() {
    let home = tmp_home("harness-stamp");
    let root = tmp_root("harness-stamp");
    // The readiness card: a bare ask refuses before it records, so the
    // stamp test asks through the full question file, node named like
    // every options-bearing ask.
    let mut r = req(QUESTION_FILE, &root);
    r.node = Some("x-aaaa".to_string());
    r.harness = Some("claude".to_string());
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 0, "lines: {:?}", answer.lines);
    let row: Value = journal_text(&root)
        .lines()
        .last()
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    // The reply ladder's resume rung and its transcript confirm resolve
    // the asker through context.harness.
    assert_eq!(
        row.pointer("/data/context/harness").and_then(Value::as_str),
        Some("claude"),
        "row: {}",
        journal_text(&root)
    );
    // No registry row joins here, so origin falls back to the request's
    // harness: the page renders the harness even before a roster joins.
    assert_eq!(
        row.pointer("/data/origin/harness").and_then(Value::as_str),
        Some("claude"),
        "row: {}",
        journal_text(&root)
    );
}

#[test]
fn a_question_missing_a_readiness_section_is_refused_and_named() {
    // The gate mirrors the mux's readiness read: each stripped section
    // is named in the refusal, nothing is recorded, no variant exits 0.
    let cases: [(&str, &str, &str, &str); 6] = [
        (
            "unknowns",
            "## Not thought through\nwhether a net-zero move between files counts\n",
            "",
            "## Not thought through",
        ),
        ("meanwhile", "## Meanwhile\nstops\n", "", "## Meanwhile"),
        (
            "why-these",
            "## Why these options\nthe three readings leads have acted on\n",
            "",
            "## Why these options",
        ),
        (
            "option-next",
            "    What happens next: unblocks four fixes today\n",
            "",
            "What happens next under every option",
        ),
        (
            "cost",
            "## Cost if wrong\nthe push allowance drops to 0\n",
            "",
            "## Cost if wrong",
        ),
        (
            "bad-reversible",
            "## Reversible\ncostly",
            "## Reversible\nmaybe",
            "## Reversible holding one word: yes, costly, or no",
        ),
    ];
    for (tag, needle, hole, want) in cases {
        let home = tmp_home(tag);
        let root = tmp_root(tag);
        let question = QUESTION_FILE.replace(needle, hole);
        let mut r = req(&question, &root);
        r.node = Some("x-aaaa".to_string());
        let answer = run_intake(&r, &home);
        assert_eq!(answer.exit_code, 2, "{tag}: lines: {:?}", answer.lines);
        assert_eq!(answer.refusal.as_deref(), Some("context"), "{tag}");
        assert!(
            answer.lines.iter().any(|l| l.contains(want)),
            "{tag}: the refusal must name {want}: {:?}",
            answer.lines
        );
        assert!(journal_text(&root).is_empty(), "{tag}: nothing recorded");
    }
}

#[test]
fn a_none_class_does_not_mask_a_why_user_deny_class() {
    let home = tmp_home("none-masks");
    let root = tmp_root("none-masks");
    let question = QUESTION_FILE.replacen(
        "recommend: 1\n",
        "recommend: 1\nclass: none\nwhy_user: taste\n",
        1,
    );
    let mut r = req(&question, &root);
    r.node = Some("x-aaaa".to_string());
    let answer = run_intake(&r, &home);
    assert_ne!(
        answer.refusal.as_deref(),
        Some("decide_yourself"),
        "{:?}",
        answer.lines
    );
}

#[test]
fn a_review_refused_subject_is_the_users_to_answer_even_when_reversible() {
    let home = tmp_home("review-refused");
    let root = tmp_root("review-refused");
    // The shape that refused before the subject check: a reversible file
    // with no why_user, so only the review-refused subject makes the
    // question the user's to answer. class law-change is one of the two
    // classes whose ladder ends on the user's board.
    let question = QUESTION_FILE
        .replacen("recommend: 1\n", "recommend: 1\nclass: law-change\n", 1)
        .replacen("## Reversible\ncostly\n", "## Reversible\nyes\n", 1);
    let mut r = req(&question, &root);
    r.node = Some("x-aaaa".to_string());
    r.subject = Some("review-refused:acme/fno#feature-b".to_string());
    let answer = run_intake(&r, &home);
    assert_ne!(
        answer.refusal.as_deref(),
        Some("decide_yourself"),
        "{:?}",
        answer.lines
    );
    assert_eq!(answer.refusal, None, "lines: {:?}", answer.lines);
    assert_eq!(answer.exit_code, 0, "lines: {:?}", answer.lines);
    // The row carries the class the user rules, so the board reads it as
    // the user's to answer.
    let row: Value = journal_text(&root)
        .lines()
        .last()
        .map(|l| serde_json::from_str(l).unwrap())
        .unwrap();
    assert_eq!(
        row.pointer("/data/class").and_then(Value::as_str),
        Some("law-change")
    );
}

#[test]
fn only_a_user_set_hold_reads_as_the_users_to_lift() {
    let dir = tempfile::tempdir().unwrap();
    let graph = dir.path().join("graph.json");
    let row = |id: &str, set_by: &str| {
        json!({
            "id": id, "title": "t", "status": "in_progress",
            "dispatch_hold": {
                "reason": "r", "release_when": "w", "set_by": set_by,
                "review_on": "2099-01-01",
            },
        })
    };
    crate::graph_store::seed_rows(
        &graph,
        &[
            row("t-0001", "user"),
            row("t-0002", "team"),
            json!({"id": "t-0003", "title": "t"}),
        ],
    )
    .unwrap();
    assert!(super::holds_set_by_user("t-0001", &graph));
    assert!(!super::holds_set_by_user("t-0002", &graph));
    assert!(!super::holds_set_by_user("t-0003", &graph));
    // The card about a hold lives as long as the hold that it names.
    let key = super::node_hold("t-0001", &graph).unwrap().key();
    let stands = |key: &str| super::node_hold_stands(key, &graph);
    assert_eq!(stands(&key), Some(true));
    assert_eq!(stands("hold-t-0001-00000000"), Some(false), "a new hold");
    assert_eq!(stands("hold-t-0003-00000000"), Some(false), "a lifted hold");
    assert_eq!(stands("hold-t-0009-00000000"), None, "no node answers");
}

fn junk_law() -> crate::law_match::LawRow {
    crate::law_match::LawRow {
        decision_id: "d-junk0001".to_string(),
        subject: Some("junk-law".to_string()),
        decision: Some("a placeholder ruling".to_string()),
        ts: Some("2026-08-29T19:20:10Z".to_string()),
        lane: Some("user".to_string()),
        authority_source: Some("operator".to_string()),
    }
}

#[test]
fn a_single_law_retraction_ask_stamps_the_machine_subject() {
    // Exactly one cited live operator-retraction law stamps
    // law-retract:<id> on the recorded question, so the board answer
    // performs the retraction in the same step. Two cited laws name no
    // single target: no stamp, the caller's subject stands.
    let home = tmp_home("retract-stamp");
    let root = tmp_root("retract-stamp");
    let question = QUESTION_FILE
        .replace("## Reversible\ncostly", "## Reversible\nyes")
        .replace(
            "Is a net-zero Python repair legal with no grant?",
            "Retract d-junk0001: the junk law ruling on junk-law?",
        );
    let mut r = req(&question, &root);
    r.subject = Some("junk-law".to_string());
    r.node = Some("x-aaaa".to_string());
    r.laws = vec![junk_law()];
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 0, "lines: {:?}", answer.lines);
    let row = journal_text(&root);
    assert!(
        row.contains("\"law-retract:d-junk0001\""),
        "stamped subject: {row}"
    );
    assert!(
        answer
            .lines
            .iter()
            .any(|l| l.contains("retraction target law-retract:d-junk0001")),
        "{:?}",
        answer.lines
    );

    let mut second = junk_law();
    second.decision_id = "d-junk0002".to_string();
    let home = tmp_home("retract-stamp-2");
    let root = tmp_root("retract-stamp-2");
    // The text cites both ids: two cited laws name no single target.
    let two_question = QUESTION_FILE
        .replace("## Reversible\ncostly", "## Reversible\nyes")
        .replace(
            "Is a net-zero Python repair legal with no grant?",
            "Retract d-junk0001 and d-junk0002: the junk laws ruling on junk-law?",
        );
    let mut r = req(&two_question, &root);
    r.subject = Some("junk-law".to_string());
    r.node = Some("x-aaaa".to_string());
    r.laws = vec![junk_law(), second];
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 0, "lines: {:?}", answer.lines);
    let row = journal_text(&root);
    assert!(
        !row.contains("law-retract"),
        "no stamp on a two-law ask: {row}"
    );
    assert!(
        row.contains("\"junk-law\""),
        "the caller's subject stands: {row}"
    );
}

#[test]
fn a_same_asker_question_file_reask_amends_the_open_row_in_place() {
    // The amend door: the same asker's question-file re-ask upgrades its
    // own open pin in place, never refuses as dedup.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let home = tmp_home("amend");
    let root = tmp_root("amend");
    let mut first = req(&pin("should we switch the lane?"), &root);
    first.subject = Some("subject-a".to_string());
    first.node = Some("x-aaaa".to_string());
    first.ask = Some("finish the lane".to_string());
    let first_answer = run_intake(&first, &home);
    assert_eq!(first_answer.exit_code, 0, "{:?}", first_answer.lines);
    let qid = first_answer.qid.clone().unwrap_or_default();

    let mut second = req(QUESTION_FILE, &root);
    second.subject = Some("subject-a".to_string());
    second.node = Some("x-aaaa".to_string());
    let answer = run_intake(&second, &home);
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    assert_eq!(answer.refusal, None);
    assert_eq!(answer.qid.as_deref(), Some(qid.as_str()), "the id stays");
    assert!(
        answer.lines.iter().any(|l| l.contains("amended")),
        "the receipt names the amend: {:?}",
        answer.lines
    );
    let journal = journal_text(&root);
    assert_eq!(journal.lines().count(), 2, "one ask, one amend envelope");
    let amended: Value = serde_json::from_str(journal.lines().last().unwrap()).unwrap();
    assert_eq!(str_field(&amended, "question_id"), Some(qid.as_str()));
    assert_eq!(
        amended
            .pointer("/data/context/blocked_because")
            .and_then(Value::as_str),
        Some("the reconcile fix and the merge_close fix are both Python edits"),
        "the re-ask file's context wins over the pin's"
    );
    assert!(
        str_field(&amended, "ask").is_some(),
        "the merge keeps the pin action the file does not name"
    );

    // The production repro: the pin row carries the asker handle but no
    // session id (the ask door resolved identity without a session), and
    // the same asker's file re-ask refused as dedup. With a session id
    // absent the asker handle decides; the pin still upgrades.
    let mut pin = req(&pin("pin without a session id?"), &root);
    pin.subject = Some("subject-c".to_string());
    pin.node = Some("x-aaaa".to_string());
    pin.ask = Some("finish the lane".to_string());
    pin.session_id = None;
    let pin_answer = run_intake(&pin, &home);
    assert_eq!(pin_answer.exit_code, 0, "{:?}", pin_answer.lines);
    let pin_qid = pin_answer.qid.clone().unwrap_or_default();

    let mut reask = req(QUESTION_FILE, &root);
    reask.subject = Some("subject-c".to_string());
    reask.node = Some("x-aaaa".to_string());
    reask.session_id = None;
    let answer = run_intake(&reask, &home);
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    assert_eq!(
        answer.qid.as_deref(),
        Some(pin_qid.as_str()),
        "the id stays"
    );
    assert!(
        answer.lines.iter().any(|l| l.contains("amended")),
        "the handle decides when a session id is absent: {:?}",
        answer.lines
    );
    let journal = journal_text(&root);
    let upgraded: Value = serde_json::from_str(journal.lines().last().unwrap()).unwrap();
    assert_eq!(str_field(&upgraded, "question_id"), Some(pin_qid.as_str()));
    assert!(
        str_field(&upgraded, "ask").is_some(),
        "the upgrade keeps the pin action"
    );
}

#[test]
fn a_stranger_question_file_reask_still_refuses_as_dedup() {
    let home = tmp_home("amend-stranger");
    let root = tmp_root("amend-stranger");
    let mut first = req(&pin("pin again?"), &root);
    first.subject = Some("subject-b".to_string());
    first.node = Some("x-aaaa".to_string());
    first.ask = Some("finish the lane".to_string());
    assert_eq!(run_intake(&first, &home).exit_code, 0);

    let mut second = req(QUESTION_FILE, &root);
    second.subject = Some("subject-b".to_string());
    second.node = Some("x-aaaa".to_string());
    second.asker = Some("worker-2".to_string());
    second.session_id = Some("s2".to_string());
    let answer = run_intake(&second, &home);
    assert_eq!(answer.exit_code, 2);
    assert_eq!(answer.refusal.as_deref(), Some("dedup"));
    assert_eq!(journal_text(&root).lines().count(), 1, "nothing written");

    // No session id on either side and a different handle: still a
    // stranger, still dedup. The handle tier never waves a stranger in.
    let mut pin = req(&pin("pin no sessions?"), &root);
    pin.subject = Some("subject-b2".to_string());
    pin.node = Some("x-aaaa".to_string());
    pin.ask = Some("finish the lane".to_string());
    pin.session_id = None;
    assert_eq!(run_intake(&pin, &home).exit_code, 0);

    let mut reask = req(QUESTION_FILE, &root);
    reask.subject = Some("subject-b2".to_string());
    reask.node = Some("x-aaaa".to_string());
    reask.session_id = None;
    reask.asker = Some("worker-2".to_string());
    let answer = run_intake(&reask, &home);
    assert_eq!(answer.exit_code, 2);
    assert_eq!(answer.refusal.as_deref(), Some("dedup"));
    assert_eq!(journal_text(&root).lines().count(), 2, "nothing written");
}

/// The ask door (no question file) from another session: the dedup
/// refusal names the open question so the second asker can answer or
/// clear it instead of asking twice.
#[test]
fn a_plain_ask_from_another_session_refuses_naming_the_open_question() {
    let home = tmp_home("ask-dedup");
    let root = tmp_root("ask-dedup");
    let mut first = req(&pin("which lane?"), &root);
    first.subject = Some("subject-ask".to_string());
    first.node = Some("x-aaaa".to_string());
    first.ask = Some("finish the lane".to_string());
    assert_eq!(run_intake(&first, &home).exit_code, 0);

    let mut second = req(&pin("which lane again?"), &root);
    second.ask = Some("finish the lane".to_string());
    second.subject = Some("subject-ask".to_string());
    second.node = Some("x-aaaa".to_string());
    second.asker = Some("worker-2".to_string());
    second.session_id = Some("s2".to_string());
    let answer = run_intake(&second, &home);
    assert_eq!(answer.exit_code, 2, "{:?}", answer.lines);
    assert_eq!(answer.refusal.as_deref(), Some("dedup"));
    let open_id = answer
        .open_id
        .clone()
        .expect("the refusal names the open one");
    assert!(
        answer
            .lines
            .iter()
            .any(|l| l.contains(&open_id) && l.contains("already waits")),
        "{:?}",
        answer.lines
    );
    assert_eq!(journal_text(&root).lines().count(), 1, "nothing written");
}

#[test]
fn law_refusal_records_nothing() {
    let home = tmp_home("law");
    let root = tmp_root("law");
    let mut r = req("test subject again?", &root);
    r.laws = vec![LawRow {
        decision_id: "d-test0001".to_string(),
        subject: Some("test-subject".to_string()),
        decision: Some("stay strict".to_string()),
        ts: Some("2026-09-01T00:00:00Z".to_string()),
        lane: Some("user".to_string()),
        authority_source: None,
    }];
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 2);
    assert_eq!(answer.refusal.as_deref(), Some("law"));
    assert!(
        answer.lines.iter().any(|l| l.contains("d-test0001")),
        "the refusal names the law id: {:?}",
        answer.lines
    );
    assert!(journal_text(&root).is_empty());
}

#[test]
fn the_ask_receipt_names_the_short_number() {
    // The env lock + pinned home keep the receipt's number mint inside
    // this test's temp store, never the machine's graph.db.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-number");
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    // A bare pin (no node, no why, no unknowns) is refused before any
    // number is minted; the same pin with every field files.
    let mut bare = req("which lane?", &root);
    bare.ask = Some("finish the lane".to_string());
    bare.index_path = Some(index.clone());
    bare.journal_path = Some(journal.clone());
    let refused = run_intake(&bare, &tmp_home("ask-number"));
    assert_eq!(refused.exit_code, 2, "{:?}", refused.lines);
    assert!(
        refused
            .lines
            .iter()
            .any(|l| l.contains("--node, ## Blocked because, ## Not thought through")),
        "{:?}",
        refused.lines
    );
    assert!(refused.qid.is_none());
    let mut r = req(&pin("which lane?"), &root);
    r.subject = Some("subject-n".to_string());
    r.node = Some("x-aaaa".to_string());
    r.ask = Some("finish the lane".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-number"));
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    let qid = answer.qid.clone().unwrap_or_default();
    // The receipt names the minted number, and the number is the key.
    let recorded = answer
        .lines
        .iter()
        .find(|l| l.contains("recorded"))
        .expect("receipt line");
    let number = recorded
        .split("recorded ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .expect("recorded token");
    // Decisions and questions share one record and one D sequence; a
    // legacy Q row keeps its number. The contract is a short number,
    // never the hash.
    assert!(
        !number.is_empty()
            && number.chars().next() == Some('D')
            && number[1..].bytes().all(|b| b.is_ascii_digit()),
        "the receipt names the number: {recorded}"
    );
    assert_eq!(number, qid, "the number is the stored question_id");
}

#[test]
fn the_ask_receipt_carries_the_explicit_probe() {
    // The explicit `probe:` key wins: the fence is parsed from the ask
    // text, the row carries it, and the receipt names the probe.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-probe-tag");
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let mut r = req(
        &pin("---\nprobe: tag:v0.4.8\n---\nApprove the release tag?"),
        &root,
    );
    r.subject = Some("subject-n".to_string());
    r.node = Some("x-aaaa".to_string());
    r.ask = Some("finish the lane".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-probe-tag"));
    assert_eq!(
        answer.exit_code, 0,
        "exit {}: {:?}",
        answer.exit_code, answer.lines
    );
    assert!(
        answer
            .lines
            .iter()
            .any(|l| l.contains("probe: tag v0.4.8 (closes when it reads done)")),
        "{:?}",
        answer.lines
    );
    // The index rows commit to the store beside the path; the raw file
    // is never appended, so the read goes through the journal fold.
    let raw = crate::event_store::journal_text(&index, &["operator_question"]);
    assert!(raw.contains("\"probe\":\"tag:v0.4.8\""), "{raw}");
}

#[test]
fn an_ask_with_no_mechanical_probe_records_none() {
    // No explicit key and no run URL or tailnet host in the ask: the
    // row records `none` and the receipt names the key to add.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-probe-none");
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let mut r = req(&pin("which lane?"), &root);
    r.subject = Some("subject-n".to_string());
    r.node = Some("x-aaaa".to_string());
    r.ask = Some("finish the lane".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-probe-none"));
    assert_eq!(
        answer.exit_code, 0,
        "exit {}: {:?}",
        answer.exit_code, answer.lines
    );
    assert!(
        answer.lines.iter().any(|l| l.contains("probe: none")
            && l.contains("not machine-checkable")
            && l.contains("probe: <kind>:<target>")),
        "receipt lines: {:?}",
        answer.lines
    );
    let raw = crate::event_store::journal_text(&index, &["operator_question"]);
    assert!(raw.contains("\"probe\":\"none\""), "index row: {raw}");
}

#[test]
fn the_append_door_writes_the_envelope_to_both_sinks() {
    let root = tmp_root("append-ok");
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let event = json!({
        "ts": "2026-10-24T12:00:00Z",
        "type": "operator_question",
        "source": "daemon",
        "data": {"question_id": "q-ap1", "question": "wake?", "ask": "answer inherit or clean",
                 "person": "caller", "asker": "daemon", "node": "x-aaaa",
                 "context": {"blocked_because": "the lane waits", "unknowns": "none"}}
    });
    // The refuse arm first: the same door takes no incomplete question.
    let bare = IntakeRequest {
        permission_hold: false,
        op: Some("append".to_string()),
        event: Some(json!({
            "ts": "2026-10-24T12:00:00Z",
            "type": "operator_question",
            "source": "daemon",
            "data": {"question_id": "q-ap0", "question": "lead stopped", "ask": "look at it"}
        })),
        journal_path: Some(journal.clone()),
        index_path: Some(index.clone()),
        storage_root: root.clone(),
        ..req("", &root)
    };
    let refused = run_intake(&bare, &tmp_home("append-ok"));
    assert_ne!(refused.exit_code, 0);
    assert!(
        refused.lines.iter().any(|l| l.contains("missing node")),
        "{:?}",
        refused.lines
    );
    assert!(!crate::events::committed_journal_text(&journal).contains("q-ap0"));
    let req = IntakeRequest {
        permission_hold: false,
        op: Some("append".to_string()),
        event: Some(event),
        journal_path: Some(journal.clone()),
        index_path: Some(index.clone()),
        storage_root: root.clone(),
        ..req("", &root)
    };
    let answer = run_intake(&req, &tmp_home("append-ok"));
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    assert_eq!(answer.qid.as_deref(), Some("q-ap1"));
    let row = crate::events::committed_journal_text(&journal)
        .lines()
        .last()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .unwrap();
    assert_eq!(
        row.pointer("/data/question_id").and_then(Value::as_str),
        Some("q-ap1")
    );
    assert_eq!(
        row.pointer("/source").and_then(Value::as_str),
        Some("daemon")
    );
    // The stamp keeps the caller's person, in both sinks.
    assert_eq!(row.pointer("/data/person"), Some(&json!("caller")));
    let indexed = crate::events::committed_journal_text(&index);
    assert!(indexed.contains("\"q-ap1\""), "{indexed}");
    assert!(indexed.contains("\"person\":\"caller\""), "{indexed}");
}

#[test]
fn a_failed_journal_append_is_fatal_and_reported() {
    let root = tmp_root("append-jfail");
    let event = json!({
        "ts": "2026-10-24T12:00:00Z",
        "type": "operator_question",
        "source": "daemon",
        "data": {"question_id": "q-ap2", "question": "wake?", "ask": "look at it",
                 "asker": "daemon", "node": "x-aaaa",
                 "context": {"blocked_because": "the lane waits", "unknowns": "none"}}
    });
    // A journal parked under a plain FILE cannot take the append: both
    // the store and the journal need that parent to be a directory.
    std::fs::write(root.join("no-such-dir"), b"not a directory").unwrap();
    let req = IntakeRequest {
        permission_hold: false,
        op: Some("append".to_string()),
        event: Some(event),
        journal_path: Some(root.join("no-such-dir").join("events.jsonl")),
        index_path: Some(root.join("questions.jsonl")),
        storage_root: root.clone(),
        ..req("", &root)
    };
    let answer = run_intake(&req, &tmp_home("append-jfail"));
    assert_eq!(answer.exit_code, 1);
    assert!(
        answer.lines[0].contains("failed to append question to project journal"),
        "{:?}",
        answer.lines
    );
}

fn seed_graph(rows: serde_json::Value) {
    let graph = crate::org_board::graph_json_path(Path::new("."));
    crate::graph_store::seed_rows(&graph, &[rows]).unwrap();
}

#[test]
fn an_ask_whose_node_reads_done_refuses_at_intake() {
    // The sweep closes an ask when its subject's node reaches a
    // terminal rung, hourly; the ask door reads the same facts before
    // filing, so the resolved subject files nothing.
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-resolved-node");
    seed_graph(json!({
        "id": "x-aaaa",
        "status": "done",
        "title": "the lane",
        "merge_status": "",
        "additional_prs": []
    }));
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let mut r = req(&pin("is the lane finished?"), &root);
    r.subject = Some("lane state".to_string());
    r.node = Some("x-aaaa".to_string());
    r.ask = Some("finish the lane".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-resolved-node"));
    assert_eq!(answer.exit_code, 2, "{:?}", answer.lines);
    assert_eq!(answer.refusal.as_deref(), Some("resolved"));
    assert!(
        answer
            .lines
            .iter()
            .any(|l| l.contains("already resolved") && l.contains("x-aaaa reads done")),
        "{:?}",
        answer.lines
    );
    let raw = crate::event_store::journal_text(&journal, &["operator_question"]);
    assert!(raw.trim().is_empty(), "nothing filed: {raw}");
}

#[test]
fn an_ask_whose_subject_pr_merged_refuses_with_the_merge() {
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-resolved-pr");
    seed_graph(json!({
        "id": "x-bbbb",
        "status": "in_progress",
        "title": "the paint",
        "merge_status": "merged",
        "pr_number": 3377,
        "pr_url": "https://github.com/o/r/pull/3377",
        "additional_prs": []
    }));
    // The merge counts only in the asker's own repo.
    for argv in [
        vec!["init", "-q"],
        vec!["remote", "add", "origin", "https://github.com/o/r"],
    ] {
        let status = std::process::Command::new("git")
            .args(&argv)
            .current_dir(&root)
            .status();
        assert!(status.is_ok_and(|s| s.success()), "git {argv:?}");
    }
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let mut r = req(&pin("should we repaint the header?"), &root);
    r.cwd = Some(root.display().to_string());
    r.subject = Some("paint re-ask PR 3377".to_string());
    r.node = Some("x-bbbb".to_string());
    r.ask = Some("finish the paint".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-resolved-pr"));
    assert_eq!(answer.exit_code, 2, "{:?}", answer.lines);
    assert!(
        answer
            .lines
            .iter()
            .any(|l| l.contains("already resolved") && l.contains("PR 3377 merged")),
        "{:?}",
        answer.lines
    );

    // A worker waits on a permission ask, whatever PR its command or its own
    // name carries.
    r.question = pin("asks to run bash on \"gh pr view PR 3377\". Allow it once?");
    r.subject = Some("pr-3377-fix permission ask per_1".to_string());
    let answer = run_intake(&r, &tmp_home("ask-resolved-pr-live"));
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
}

#[test]
fn a_live_subject_files_exactly_as_before_the_check() {
    // No graph row, no resolution: the ask files with the receipt it
    // always carried (the refuse arm lives in the two tests above).
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let root = tmp_root("ask-live-subject");
    let index = root.join("questions.jsonl");
    let journal = root.join("journal").join("events.jsonl");
    let mut r = req(&pin("Approve the lane order?"), &root);
    r.subject = Some("lane order".to_string());
    r.node = Some("x-cccc".to_string());
    r.ask = Some("finish the lane".to_string());
    r.index_path = Some(index.clone());
    r.journal_path = Some(journal.clone());
    let answer = run_intake(&r, &tmp_home("ask-live-subject"));
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    assert_ne!(answer.refusal.as_deref(), Some("resolved"));
    let raw = crate::event_store::journal_text(&journal, &["operator_question"]);
    assert!(raw.contains("lane order"), "filed: {raw}");
}

#[test]
fn demo_host_overrides_the_real_host_in_a_question_origin() {
    assert_eq!(
        demo_or_real_host(Some("demo-host".into()), "studio-a".into()),
        "demo-host"
    );
    assert_eq!(
        demo_or_real_host(Some(String::new()), "studio-a".into()),
        "studio-a"
    );
    assert_eq!(demo_or_real_host(None, "studio-a".into()), "studio-a");
}

/// An in-process asker's generated file passes the same door a person's does:
/// its options and sections parse, so it files instead of reading as a pin.
#[test]
fn a_generated_question_file_is_admitted() {
    let home = tmp_home("generated");
    let root = tmp_root("generated");
    let text = crate::outstanding_cmds::question_file_text(crate::outstanding_cmds::QuestionFile {
        question: "Allow the command once or deny it?",
        options: &[("allow_once", "the command runs"), ("deny", "it does not")],
        blocked_because: "the session holds",
        rationale: "a person allows it",
        downside: "the session waits",
        recommend: 1,
        recommend_why: "the narrowest grant",
        not_thought_through: "a longer grant",
        tried: "nothing",
        evidence: "the door filed it",
        reversible: "no",
        meanwhile: "other work moves",
    });
    let mut r = req(&text, &root);
    r.node = Some("x-1".into());
    r.ask = Some("the user answers it".into());
    r.index_path = Some(root.join("questions.jsonl"));
    let answer = run_intake(&r, &home);
    assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
    assert!(answer.qid.is_some());
}

#[test]
fn visual_taste_question_requires_screens_but_words_and_names_do_not() {
    let _env = crate::law_match::scope_tests::DoorEnv::new();
    let home = tmp_home("visual-taste");
    let root = tmp_root("visual-taste");
    for (title, visual) in [
        (
            "Does the new Mods page look right to you, so PR 1585 can merge?",
            true,
        ),
        ("How does the new page look in PR 1585?", true),
        ("Should PR 1585 call it Mods or Extensions?", false),
        ("Does this wording sound right?", false),
        ("What name fits the new page in PR 1585?", false),
        ("Does this wording look right in PR 1585?", false),
        ("Should I look up a new name for PR 1585?", false),
    ] {
        let question = QUESTION_FILE
            .replace("recommend: 1", "recommend: 1\nclass: taste")
            .replace("Is a net-zero Python repair legal with no grant?", title)
            + "\n## Evidence\n/tmp/mods.html\n";
        let mut r = req(&question, &root);
        r.node = Some("x-aaaa".to_string());
        r.subject = Some(title.to_string());
        let answer = run_intake(&r, &home);
        if visual {
            assert_eq!(
                answer.refusal.as_deref(),
                Some("screens"),
                "{:?}",
                answer.lines
            );
            assert_eq!(
                answer.lines,
                ["outstanding: refused: attach screenshots with --image <path>."]
            );
            let image = root.join("mods.png");
            std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
            r.images = vec![image];
            r.screens_dir = Some(root.join("screens"));
            let admitted = run_intake(&r, &home);
            assert_eq!(admitted.exit_code, 0, "{:?}", admitted.lines);
        } else {
            assert_eq!(answer.exit_code, 0, "{:?}", answer.lines);
        }
    }
}

#[test]
fn only_the_permission_hold_files_a_permission_ask_without_a_node() {
    let home = tmp_home("hold");
    let root = tmp_root("hold");
    let text = crate::outstanding_cmds::question_file_text(crate::outstanding_cmds::QuestionFile {
        question: "Thread worker w1 (codex) asks to run a command. Allow it once or deny it?",
        options: &[("allow_once", "it runs once"), ("deny", "it is refused")],
        blocked_because: "the session holds until a person answers",
        rationale: "the worker cannot run it before a person allows it",
        downside: "the session waits",
        recommend: 1,
        recommend_why: "the narrowest grant",
        not_thought_through: "a longer grant",
        tried: "the worker cannot approve itself",
        evidence: "codex",
        reversible: "no",
        meanwhile: "the worker holds",
    });
    let mut ask = req(&text, &root);
    ask.subject = Some(format!("w1{}7", crate::thread_permission::SUBJECT_MARK));

    // An agent's own ask carrying the mark is refused like any other.
    let typed = run_intake(&ask, &home);
    assert_eq!(typed.refusal.as_deref(), Some("node_pointer"));

    // So is a raw envelope through the append door.
    let mut append = req("", &root);
    append.op = Some("append".to_string());
    append.event = Some(serde_json::json!({"type": "operator_question",
        "data": {"question_id": "q-raw", "subject": ask.subject}}));
    assert_eq!(
        run_intake(&append, &home).refusal.as_deref(),
        Some("node_pointer")
    );

    ask.permission_hold = true;
    let held = run_intake(&ask, &home);
    assert_eq!(held.exit_code, 0, "{:?}", held.lines);
}
