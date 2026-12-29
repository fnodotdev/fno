use super::*;

fn question(id: &str, node: &str, text: &str, prs: &[u64]) -> Question {
    Question {
        id: id.into(),
        ts: "2026-12-29T10:15:45Z".into(),
        question: text.into(),
        node: Some(node.into()),
        asker: Some("71e61ddb".into()),
        session_id: Some("71e61ddb-aeb5".into()),
        prs: prs.to_vec(),
        ..Default::default()
    }
}

#[test]
fn a_pr_a_node_or_a_worker_finds_its_question_and_how_to_answer_it() {
    let mut far = question("D4598", "x-19ab", "May I push the fix?", &[1990]);
    far.host = Some("studio64".into());
    far.asker_name = Some("t-clippy".into());
    let near = question("D4600", "x-2bba", "Merge now, t-two-panes asks?", &[]);
    let board = Board {
        questions: vec![far, near],
        lag: None,
    };
    let graph = Path::new("/nonexistent/graph.db");
    let ids = |word: &str| -> String {
        let subject = Subject::parse(word, graph, &[]);
        let found = matches(&[subject], &board).into_iter();
        found.map(|q| q.id.clone()).collect()
    };
    for word in [
        "1990", "#1990", "PR1990", "pr#1990", "D4598", "d4598", "t-clippy",
    ] {
        assert_eq!(ids(word), "D4598", "{word}");
    }
    assert_eq!(ids("t-two-panes"), "D4600");
    assert_eq!(ids("t-two"), "", "a part of a name is another worker");
    assert_eq!(ids("199"), "");
    let node = Subject::Node("x-19ab".into());
    assert_eq!(matches(&[node.clone()], &board).len(), 1);

    let (text, found) = answer(&[node], &board);
    assert!(found);
    assert_eq!(
        text,
        "D4598  May I push the fix?\n  PR 1990; node x-19ab; asked by t-clippy on studio64; \
2026-12-29\n  Answer: fno inbox outstanding clear D4598 --answer \"...\""
    );
    // A refused review needs the user's Allow on the board. Another refused
    // permission is allowed in the worker's chat.
    let refused = |subject: Option<&str>, text: &str| {
        let mut q = question("D4649", "x-19ab", text, &[]);
        q.subject = subject.map(str::to_string);
        q.asker_name = Some("t-clippy".into());
        q.host = Some("studio64".into());
        card(&q)
    };
    for (subject, text, step) in [
        (
            Some("review-refused:acme/fno#feature-b"),
            "Allow it?",
            "\n  Answer, for a refused record, review or merge: fno inbox outstanding clear D4649 \
--answer Allow\n  Only for a refused record, a new review in the chat works too: t-clippy on \
studio64: claude --resume 71e61ddb-aeb5",
        ),
        (
            None,
            "x-19ab: auto mode refused one command. What now?",
            "2026-12-29\n  Allow it in the chat of t-clippy on studio64: claude --resume 71e61ddb-aeb5",
        ),
    ] {
        let text = refused(subject, text);
        assert!(text.ends_with(step), "{text}");
    }
    let policy = refused(None, "Is auto mode the default for new workers?");
    assert!(policy.contains("clear D4649 --answer"), "{policy}");
    assert_eq!(run(&["pr".into()], false, graph), 2, "no PR number: usage");

    let (text, found) = answer(&[Subject::Pr(7)], &board);
    assert!(!found);
    assert_eq!(text, "No open question for PR 7.");
}
