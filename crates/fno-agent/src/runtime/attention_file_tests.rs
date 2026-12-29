use super::*;
use crate::attention::{Asker, ItemOption, Recommendation};

fn item() -> AttentionItem {
    AttentionItem {
        host: None,
        probe: None,
        recovery_batch: None,
        id: "q-e5e5520b".into(),
        kind: "question".into(),
        title: "Rule on the Python-tree law: which reading?".into(),
        body: Some("The law blocks three plans while it waits.".into()),
        project: "fno".into(),
        priority: "normal".into(),
        created_at: "2026-09-22T12:00:00Z".into(),
        deadline: None,
        on_silence: None,
        class: None,
        blocks: vec!["x-aaaa".into()],
        subject: None,
        asker: Some(Asker {
            handle: "s1".into(),
            session_id: Some("s1-full-uuid".into()),
            harness: Some("claude".into()),
            rank: None,
            live: None,
            reach: None,
            person: None,
        }),
        node: Some("x-bbbb".into()),
        blocked_because: Some("the ruling decides which gate ships".into()),
        options_rationale: Some("both readings ship the same tests".into()),
        recommendation: Some(Recommendation {
            option: 2,
            why: "the strict reading blocks the least".into(),
            downside: Some("one release carries the shim".into()),
        }),
        options: vec![
            ItemOption {
                n: 1,
                text: "Yes, net zero needs no grant".into(),
                next: Some("open the gate".into()),
                pros: vec!["fast".into()],
                cons: vec![],
            },
            ItemOption {
                n: 2,
                text: "Stay strict".into(),
                next: None,
                pros: vec![],
                cons: vec![],
            },
            ItemOption {
                n: 3,
                text: "Push gate is law".into(),
                next: None,
                pros: vec![],
                cons: vec![],
            },
        ],
        unknowns: Some("whether the gate reads the store".into()),
        reversible: Some("yes".into()),
        cost_if_wrong: Some("one wasted release".into()),
        meanwhile: Some("proceeds on the strict reading".into()),
        ready: true,
        missing: vec![],
        state: "open".into(),
        settled: false,
        images: vec![],
        ..Default::default()
    }
}

fn routing() -> Routing {
    Routing {
        session_name: Some("worker-1".into()),
        harness: Some("claude".into()),
        model: None,
        epic: Some("x-aaaa".into()),
        team: None,
        lead: Some("lead-fno".into()),
    }
}

#[test]
fn ac3_hp_full_question_renders_frontmatter_and_body() {
    let mut permission = item();
    permission.subject = Some("worker permission ask req".into());
    permission.title = format!("run [x] | {} end", "a".repeat(121));
    permission.body = Some("echo %%hidden%%".into());
    permission.evidence = Some("patch %%change%%".into());
    let page = render_page(&permission, &routing());
    let (front, body) = parse_page(&page).unwrap();
    assert_eq!(front.title, permission.title);
    assert!(body.contains("&#37;&#37;hidden&#37;&#37;"));
    assert!(body.contains("&#37;&#37;change&#37;&#37;"));

    let page = render_page(&item(), &routing());
    let (front, body) = parse_page(&page).unwrap();
    assert_eq!(front.question_id, "q-e5e5520b");
    assert_eq!(front.kind, "question");
    assert_eq!(front.status, "open");
    assert_eq!(front.title, "Rule on the Python-tree law: which reading?");
    assert_eq!(
        front.aliases,
        vec!["Rule on the Python-tree law: which reading?"]
    );
    assert_eq!(front.asked_at, "2026-09-22T12:00:00Z");
    assert_eq!(front.harness_session_id, "s1-full-uuid");
    assert_eq!(front.session_name, "worker-1");
    assert_eq!(front.harness, "claude");
    assert_eq!(
        front.model, "unknown",
        "unmeasured asker fact reads unknown"
    );
    assert_eq!(front.node, "x-bbbb");
    assert_eq!(front.blocks, vec!["x-aaaa"]);
    assert_eq!(front.epic, "x-aaaa");
    assert_eq!(front.team, "none", "absent routing fact reads none");
    assert_eq!(front.lead, "lead-fno");
    assert_eq!(front.answer.as_deref(), Some(""));
    assert_eq!(front.ask, front.title);
    assert_eq!(
        front.recommend, "b",
        "recommendation 2 renders as its letter"
    );
    for column in ["a", "b", "c"] {
        assert!(
            front.extra.contains_key(column),
            "option column {column} present: {:?}",
            front.extra
        );
    }
    assert!(body.contains("# Rule on the Python-tree law: which reading?"));
    assert!(body.contains("- [ ] 1. Yes, net zero needs no grant. Next: open the gate. Pro: fast"));
    assert!(body.contains("- [ ] 2. Stay strict"));
    assert!(body.contains("Blocked because: the ruling decides which gate ships"));
    assert!(body.contains("Recommended: 2, because the strict reading blocks the least. Downside: one release carries the shim."));
    assert!(body.contains("Reversible: yes. Cost if wrong: one wasted release"));
    assert!(body.contains("Meanwhile: proceeds on the strict reading"));
    assert!(body.contains("<!-- Tick one option above"));
    assert!(!body.contains("## Screens"), "no images, no heading");
    let mut shot = item();
    shot.images = vec!["/v/questions/screens/q-e5e5520b-1-bell.png".into()];
    let (_, body) = parse_page(&render_page(&shot, &routing())).unwrap();
    let screens = body.find("## Screens\n\n![[q-e5e5520b-1-bell.png]]\n");
    assert!(
        screens.is_some_and(|i| i < body.find("## Options").unwrap()),
        "{body}"
    );

    // The question template's own shape: each clause closes with a
    // period and the reason leads with "Option N,". The page reads the same.
    let mut shaped = item();
    shaped.options[0].text = "Yes, net zero needs no grant.".into();
    shaped.options[0].next = Some("open the gate.".into());
    shaped.options[1].text = "Stay strict...".into();
    if let Some(rec) = shaped.recommendation.as_mut() {
        rec.why = "Option 2, the strict reading blocks the least.".into();
    }
    let (_, shaped_body) = parse_page(&render_page(&shaped, &routing())).unwrap();
    assert!(shaped_body
        .contains("- [ ] 1. Yes, net zero needs no grant. Next: open the gate. Pro: fast"));
    assert!(shaped_body.contains("Recommended: 2, because the strict reading blocks the least. Downside: one release carries the shim."));
    assert!(
        shaped_body.contains("- [ ] 2. Stay strict...\n"),
        "an ellipsis keeps its dots"
    );
    // Free prose that only starts with the option name keeps every word.
    assert_eq!(
        reason("Option 2 is the safest", "2"),
        "Option 2 is the safest"
    );
    assert_eq!(reason("Option 2 because it is safe", "2"), "it is safe");
}

#[test]
fn ac3_edge_answer_precedence_done_tick_words() {
    let page = render_page(&item(), &routing());
    // One ticked option.
    let ticked = page.replacen("- [ ] 2.", "- [x] 2.", 1);
    assert_eq!(read_page_answer(&ticked), FileAnswer::Option(2));
    // Two ticked options.
    let two = ticked.replacen("- [ ] 1.", "- [x] 1.", 1);
    assert_eq!(read_page_answer(&two), FileAnswer::TwoTicked);
    // An unticked option is never an answer.
    assert_eq!(read_page_answer(&page), FileAnswer::None);
    // Words under ## Answer.
    let words = page.replace(
        "<!-- Tick one option above, or write your answer below. -->",
        "take the narrow reading",
    );
    assert_eq!(
        read_page_answer(&words),
        FileAnswer::Words("take the narrow reading".into())
    );
    // The writer's comment never reads as words; multi-line words join.
    let commented = words.replace(
        "take the narrow reading",
        "<!-- Tick one option above -->\nfirst line\nsecond line",
    );
    assert_eq!(
        read_page_answer(&commented),
        FileAnswer::Words("first line second line".into())
    );
}
