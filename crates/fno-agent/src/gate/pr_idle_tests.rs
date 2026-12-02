use super::*;
use std::cell::RefCell;

fn ready(pr: u64, head: &str) -> Read {
    Read {
        pr,
        head: head.into(),
        ready: true,
        green: true,
        held: false,
    }
}

/// The door's answer for a ready and green head that carries these
/// warnings.
fn answer(warnings: Value) -> String {
    json!({"head": "abc", "ready": true, "green": true, "merge_decision": {"warnings": warnings}})
        .to_string()
}

/// One pass of [`run_repo`] over these reads: how many lead mails and
/// phone notices it sent.
fn sends(home: &AgentsHome, now: i64, open: &HashSet<u64>, reads: &[Read]) -> (usize, u32) {
    let mail: RefCell<Vec<(String, String)>> = Default::default();
    let mut deliver = |argv: &[String], _: &str| {
        mail.borrow_mut().push((argv[8].clone(), argv[9].clone()));
        (0, "accepted-new-turn".into(), String::new())
    };
    let phones: RefCell<u32> = Default::default();
    let mut phone = |_: &str, _: &str, _: Option<&str>| {
        *phones.borrow_mut() += 1;
        true
    };
    run_repo(
        home,
        now,
        "o/r",
        Some(open),
        reads,
        &["lead-a".to_string()],
        &mut deliver,
        &mut phone,
    )
    .unwrap();
    (mail.into_inner().len(), phones.into_inner())
}

#[test]
fn a_ready_pr_alarms_every_lead_and_the_phone_at_two_hours_and_again_at_six() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let leads = vec!["lead-a".to_string(), "lead-b".to_string()];
    let mail: RefCell<Vec<(String, String)>> = Default::default();
    let mut deliver = |argv: &[String], _: &str| {
        mail.borrow_mut().push((argv[8].clone(), argv[9].clone()));
        (0, "accepted-new-turn".into(), String::new())
    };
    let phoned: RefCell<Vec<String>> = Default::default();
    let mut phone = |title: &str, _: &str, _: Option<&str>| {
        phoned.borrow_mut().push(title.to_string());
        true
    };
    let open: HashSet<u64> = [7].into();
    let reads = [ready(7, "abc")];
    let mut pass = |now: i64| {
        run_repo(
            &home,
            now,
            "o/r",
            Some(&open),
            &reads,
            &leads,
            &mut deliver,
            &mut phone,
        )
        .unwrap()
    };
    let t0 = 1_000_000;
    pass(t0);
    pass(t0 + RAISE_AFTER_MS - 1);
    assert!(mail.borrow().is_empty(), "a fresh green PR is no news");
    pass(t0 + RAISE_AFTER_MS);
    pass(t0 + RAISE_AFTER_MS + 60_000);
    {
        let mail = mail.borrow();
        let to: Vec<&str> = mail.iter().map(|(to, _)| to.as_str()).collect();
        assert_eq!(to, vec!["lead-a", "lead-b"], "each lead once at 2h");
        assert!(mail[0].1.contains("`fno do pr merge 7`"), "{}", mail[0].1);
        assert!(mail[0].1.contains("for 2h00m"), "{}", mail[0].1);
    }
    assert_eq!(
        phoned.borrow().as_slice(),
        ["PR 7 green and unmerged 2h00m"]
    );
    pass(t0 + RERAISE_AFTER_MS);
    pass(t0 + RERAISE_AFTER_MS + 60_000);
    assert_eq!(mail.borrow().len(), 4, "each lead once more at 6h");
    assert!(mail.borrow()[3].1.contains("second alarm"));
    assert_eq!(phoned.borrow().len(), 2);
}

#[test]
fn a_held_or_unmeasured_read_starts_no_clock_and_never_alarms() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let open: HashSet<u64> = [7].into();
    let t0 = 1_000_000;
    // CI never measured this head: the status door reads ready, not green.
    let unmeasured = [Read {
        green: false,
        ..ready(7, "abc")
    }];
    // Ready and green, and held all the same: the merge door holds on the
    // Docs line, or nobody reviewed the head.
    let held: Vec<Read> = [
        "docs_line_missing",
        "review_coverage_uncovered",
        "review_coverage_unknown",
    ]
    .iter()
    .map(|code| read_answer(7, &answer(json!([{ "code": code }]))).unwrap())
    .collect();
    // A ready answer that carries no decision is no proof of review.
    let undecided = [read_answer(
        7,
        &json!({"head": "abc", "ready": true, "green": true}).to_string(),
    )
    .unwrap()];
    assert!(
        held.iter()
            .chain(&undecided)
            .all(|r| r.held && r.ready && r.green),
        "{held:?}"
    );
    for now in [t0, t0 + RAISE_AFTER_MS, t0 + RAISE_AFTER_MS + 60_000] {
        assert_eq!(sends(&home, now, &open, &unmeasured), (0, 0));
        for read in held.iter().chain(&undecided) {
            assert_eq!(sends(&home, now, &open, std::slice::from_ref(read)), (0, 0));
        }
    }
    assert!(
        !file(&home, "o/r", 7).exists(),
        "no clock on a held or unmeasured read"
    );
    body_hold_drops_the_clock(&home, t0);
    // A warning that holds no merge holds no alarm.
    let look_only = read_answer(7, &answer(json!([{ "code": "visual_approval" }]))).unwrap();
    assert!(look_only.ready && look_only.green && !look_only.held);
    // An answer with no head is no read, and a PR with no read keeps its
    // clock.
    let headless =
        json!({"pr": "7", "verdict": "unknown", "green": false, "settled": false, "ready": false});
    assert!(read_answer(7, &headless.to_string()).is_none());
    let clock = Seen {
        head: "abc".into(),
        ready_since_ms: t0,
        ..Seen::default()
    };
    assert!(state::write_json_atomic(&file(&home, "o/r", 7), &clock).is_ok());
    assert_eq!(sends(&home, t0, &open, &[]), (0, 0));
    assert!(
        file(&home, "o/r", 7).exists(),
        "a PR with no read keeps its clock"
    );
}

/// A PR whose body names a merge hold leaves the open set the way a draft
/// does, loses its clock, and starts a fresh one when the words go. The
/// order "do not merge" holds a PR the same way. The phrase "merge hold"
/// inside a sentence does not.
fn body_hold_drops_the_clock(home: &AgentsHome, t0: i64) {
    let row = |number: u64, draft: bool, body: Option<&str>| json!({"number": number, "draft": draft, "body": body});
    let listing = |body: &str| {
        open_prs(vec![
            row(7, false, Some("A plain change.")),
            row(8, false, Some(body)),
            row(
                9,
                false,
                Some("Docs only. Do not merge this PR before that code merges."),
            ),
            row(10, true, Some("A draft.")),
            row(
                11,
                false,
                Some("A merge hold in the plan frontmatter blocks dispatch."),
            ),
            row(12, false, None),
        ])
    };
    let held_body = "## Merge hold\n\nThe merge waits for the release tag.";
    let skipped: HashSet<u64> = [7, 11, 12].into();
    assert_eq!(listing(held_body), skipped);
    assert_eq!(listing("**MERGE HOLD** until the release tag"), skipped);
    let stale = Seen {
        head: "def".into(),
        ready_since_ms: t0,
        raised: 1,
        ..Seen::default()
    };
    let path = file(home, "o/r", 8);
    assert!(state::write_json_atomic(&path, &stale).is_ok());
    assert_eq!(sends(home, t0, &skipped, &[]), (0, 0));
    assert!(!path.exists(), "a body-held PR loses its clock");
    // The author removed the words: the PR is open again, and its clock
    // starts from zero.
    let open_again: HashSet<u64> = [7, 8, 11, 12].into();
    assert_eq!(listing("A plain change too."), open_again);
    assert_eq!(
        sends(home, t0 + RERAISE_AFTER_MS, &open_again, &[ready(8, "def")]),
        (0, 0)
    );
    let seen: Seen = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        seen.ready_since_ms,
        t0 + RERAISE_AFTER_MS,
        "the clock starts from zero"
    );
}
