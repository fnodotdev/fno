use super::*;
use crate::question_sweep::RungFacts;
use serde_json::json;

/// A stored row as the question store holds it: no subject, the PR only in
/// the text.
fn row(question: &str, class: &str, why_user: &str) -> Value {
    json!({
        "question": question,
        "class": class,
        "why_user": why_user,
        "cwd": "/repo",
        "node": "x-a",
        "options": [{"n": 1, "text": "Merge it."}, {"n": 2, "text": "Hold."}],
    })
}

/// One contract: which rows are a merge question, and when that merge is
/// already done. The user still owes every row in the second table.
#[test]
fn a_merge_question_names_one_pr_and_settles_in_its_own_repo() {
    names_its_one_pr();
    leaves_what_the_user_owes();
    a_refusal_keeps_the_route_and_not_the_close();
    settles_only_in_its_repo();
}

fn names_its_one_pr() {
    for (question, class, why_user, pr) in [
        ("Has the update test passed for PR 2042 at 2c945613b8, so that I release hold D4667 and merge?", "gate-override", "", 2042),
        ("Merge PR 2043 at fc6af5d973?", "irreversible", "irreversible merge; the lead is unreachable", 2043),
        ("Merge PR #2044 at head 044011bd9df1?", "gate-override", "", 2044),
        ("Can PR 2039 merge to main at 02d5531762? The dispatch holds it for a lead read.", "irreversible", "irreversible", 2039),
        ("PR 2026 is green and reviewed. Who gives it the lead's read before merge?", "none", "outside-reach", 2026),
        ("Approve PR 2019 at head fe52be0668dabf63b83c89babb89321ae9f5ea38?", "irreversible", "", 2019),
        ("Approve the merge of PR 2002 at head 5548649ac6f180831dd9dab85e58c717c092fa2c?", "irreversible", "", 2002),
        ("Approve PR #2001 at head 66b2a74e4432dcd41a0d72153752aa7bcbe5cf3a for merge?", "irreversible", "", 2001),
        ("Approve merge of PR 1995 at head 8c53522f80cd44d5eae74ba10c0ccfaa280bb589?", "irreversible", "irreversible", 1995),
        ("PR 1983 is green at bc83e26adb. Does the approval of 5516a48c35 cover it, so I can merge?", "irreversible", "irreversible", 1983),
    ] {
        assert_eq!(merge_ask(&row(question, class, why_user)), Some(pr), "{question}");
    }
}

fn leaves_what_the_user_owes() {
    for (why, data) in [
        (
            "look question",
            row("Merge PR 1506?", "none", "taste"),
        ),
        (
            "visual approval subject",
            {
                let mut d = row("Merge PR 7?", "", "");
                d.as_object_mut()
                    .unwrap()
                    .insert("subject".into(), json!("visual approval PR 7 at 05ea5bcc"));
                d
            },
        ),
        (
            "product choice",
            row(
                "PR 2040 review record is verdict=fail. Accept the finding and merge, or change the code?",
                "",
                "",
            ),
        ),
        (
            "auto mode refusal",
            row(
                "Allow the merge of PR 2045 in the chat t-x?",
                "gate-override",
                "money-security",
            ),
        ),
        (
            "two PRs",
            row(
                "Do you approve the shots for PR 1435, so PR 1435 and then fno-web#434 can merge?",
                "",
                "",
            ),
        ),
        (
            "mention only",
            row("PR 1990 is in. Which theme next?", "", ""),
        ),
        ("merge grant subject", {
            let mut d = row("Merge PR 2739?", "", "");
            d.as_object_mut()
                .unwrap()
                .insert("subject".into(), json!("merge-grant:o/r#2739@a29b38c"));
            d
        }),
        ("review refused subject", {
            let mut d = row("Merge PR 1855?", "gate-override", "law-change");
            d.as_object_mut()
                    .unwrap()
                    .insert("subject".into(), json!("review-refused:github.com/o/r#feature/x"));
            d
        }),
    ] {
        assert_eq!(merge_ask(&data), None, "{why}");
    }
}

/// A permission refusal is the user's to lift, so the row is never moved. It
/// stays a merge question, so the merge still closes it.
fn a_refusal_keeps_the_route_and_not_the_close() {
    for why in [
        "auto mode blocked the merge",
        "the classifier stopped the worker",
        "the merge was denied",
        "the harness stopped the merge",
        "the sandbox blocks it",
        "it needs your permission",
    ] {
        let mut data = row("Merge PR 9?", "", "");
        data.as_object_mut()
            .unwrap()
            .insert("why".into(), json!(why));
        assert_eq!(merge_ask(&data), Some(9), "{why}");
        assert!(names_a_refusal(&data), "{why}");
        let stored = json!({"type": "operator_question", "data": {
            "question_id": "D1", "question": "Merge PR 9?", "why": why}});
        assert!(
            on_the_users_board(&stored.to_string(), &[]).is_empty(),
            "{why}"
        );
    }
    let mut refused = row("Merge PR 9?", "", "");
    refused
        .as_object_mut()
        .unwrap()
        .insert("why".into(), json!("the merge door refused it"));
    assert!(!names_a_refusal(&refused), "a lead's case");
}

fn settles_only_in_its_repo() {
    let data = row("Merge PR 1281?", "irreversible", "irreversible");
    let nodes = vec!["x-a".to_string()];
    let mut facts = RungFacts::default();
    facts
        .merged_repos
        .insert("x-a".into(), vec![(1281, "github.com/o/old".into())]);
    facts
        .repos
        .insert("/repo".into(), "github.com/o/new".into());
    assert!(!settled(1281, &data, &nodes, &facts), "other repo");

    facts
        .repos
        .insert("/repo".into(), "github.com/o/old".into());
    assert!(settled(1281, &data, &nodes, &facts), "same repo");

    let mut read = RungFacts::default();
    read.pr_open.insert(("/repo".into(), 1281), false);
    read.repos.insert("/repo".into(), "github.com/o/new".into());
    assert!(!settled(1281, &data, &nodes, &read), "node repo unknown");
    read.pr_repos
        .insert("x-a".into(), vec!["github.com/o/new".into()]);
    assert!(
        settled(1281, &data, &nodes, &read),
        "read closed through cwd"
    );
    // The same number in this repo says nothing about a node of another.
    read.pr_repos
        .insert("x-a".into(), vec!["github.com/o/web".into()]);
    assert!(!settled(1281, &data, &nodes, &read), "node of another repo");
    read.pr_repos.clear();
    read.node_cwds.insert("x-a".into(), "/web".into());
    read.repos.insert("/web".into(), "github.com/o/web".into());
    assert!(
        !settled(1281, &data, &nodes, &read),
        "project of another repo"
    );
}
