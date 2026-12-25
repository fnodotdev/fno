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
        mail.borrow_mut().push((argv[7].clone(), argv[8].clone()));
        (0, "accepted-new-turn".into(), String::new())
    };
    let phones: RefCell<u32> = Default::default();
    let mut phone = |_: &str, _: &str, _: Option<&str>| {
        *phones.borrow_mut() += 1;
        true
    };
    let sights: HashMap<u64, Sight> = reads
        .iter()
        .map(|read| {
            (
                read.pr,
                Sight {
                    order_id: None,
                    row_live: false,
                },
            )
        })
        .collect();
    run_repo(
        home,
        now,
        "o/r",
        Some(open),
        reads,
        &sights,
        &|_pr| vec!["lead-a".to_string()],
        &mut deliver,
        &mut phone,
    )
    .unwrap();
    (mail.into_inner().len(), phones.into_inner())
}

/// One pass over these reads with a runner that records every command argv
/// it is handed: mails, phones, and the `fno inbox decide` record calls.
fn sighted_pass(
    home: &AgentsHome,
    now: i64,
    open: &HashSet<u64>,
    reads: &[Read],
    sights: &HashMap<u64, Sight>,
    decides: &RefCell<Vec<Vec<String>>>,
    mails: &RefCell<Vec<(String, String)>>,
    phones: &RefCell<u32>,
) {
    let mut deliver = |argv: &[String], _: &str| {
        if argv.get(1).map(String::as_str) == Some("inbox")
            && argv.get(2).map(String::as_str) == Some("decide")
        {
            decides.borrow_mut().push(argv.to_vec());
        } else if let (Some(from), Some(to)) = (argv.get(7), argv.get(8)) {
            mails.borrow_mut().push((from.clone(), to.clone()));
        }
        (0, "accepted-new-turn".into(), String::new())
    };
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
        sights,
        &|_pr| vec!["lead-a".to_string()],
        &mut deliver,
        &mut phone,
    )
    .unwrap();
}

#[test]
fn a_ready_pr_alarms_every_lead_and_the_phone_at_two_hours_and_again_at_six() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let leads = vec!["lead-a".to_string(), "lead-b".to_string()];
    let mail: RefCell<Vec<(String, String)>> = Default::default();
    let mut deliver = |argv: &[String], _: &str| {
        mail.borrow_mut().push((argv[7].clone(), argv[8].clone()));
        (0, "accepted-new-turn".into(), String::new())
    };
    let phoned: RefCell<Vec<String>> = Default::default();
    let mut phone = |title: &str, _: &str, _: Option<&str>| {
        phoned.borrow_mut().push(title.to_string());
        true
    };
    let open: HashSet<u64> = [7].into();
    let reads = [ready(7, "abc")];
    let sights: HashMap<u64, Sight> = reads
        .iter()
        .map(|read| {
            (
                read.pr,
                Sight {
                    order_id: None,
                    row_live: false,
                },
            )
        })
        .collect();
    let mut pass = |now: i64| {
        run_repo(
            &home,
            now,
            "o/r",
            Some(&open),
            &reads,
            &sights,
            &|_pr| leads.clone(),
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
    // Docs line, or the review record could not be read.
    let held: Vec<Read> = ["docs_line_missing", "review_coverage_unknown"]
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

/// A PR that is not green skips the full read and still resets: its clock
/// goes, its consumed order stays, and a green one takes the full answer.
#[test]
fn a_pr_that_is_not_green_resets_without_the_full_read() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let open: HashSet<u64> = [7].into();
    let ci = |verdict: &str| crate::pr_status::cache::CiRead {
        head: "def".into(),
        verdict: verdict.into(),
        settled: true,
    };
    let clock = file(&home, "o/r", 7);
    let cursor = order_file(&home, "o/r", 7);
    let started = Seen {
        head: "abc".into(),
        ready_since_ms: 1,
        ..Seen::default()
    };
    state::write_json_atomic(&clock, &started).unwrap();
    state::write_json_atomic(&cursor, &OrderCursor { hold_comment_id: 9 }).unwrap();

    let (read, settled) =
        read_past_ci(7, ci("red"), || panic!("a red PR needs no preview")).unwrap();
    assert_eq!((read.head.as_str(), settled), ("def", true));
    assert_eq!(sends(&home, RAISE_AFTER_MS * 9, &open, &[read]), (0, 0));
    assert!(!clock.exists(), "a PR that is not green starts over");
    assert_eq!(order_cursor(&home, "o/r", 7), 9);

    let full = read_past_ci(7, ci("green"), || Some((ready(7, "def"), false)));
    assert_eq!(full, Some((ready(7, "def"), false)));
    a_saved_read_answers_until_the_pr_or_a_hold_changes(&home);
}

/// A settled read answers from disk, so a restart costs no door read. A new
/// head, a new `updated_at`, a changed or unread hold, an hour and a damaged
/// file each read again. An unsettled read is never saved.
fn a_saved_read_answers_until_the_pr_or_a_hold_changes(home: &AgentsHome) {
    let path = memo_file(home, "o/r", 7);
    let at = RAISE_AFTER_MS;
    let listed = |head: &str, updated: &str| -> Listed {
        serde_json::from_value(json!({"number": 7, "head": {"sha": head, "ref": "b"},
            "updated_at": updated, "html_url": "u", "body": null}))
        .unwrap()
    };
    let freeze = |lift: &str| Holds {
        freeze: Some(lift.into()),
        ..Holds::default()
    };
    // Whether a pass at `now` went to the door.
    let reads = |now: i64, head: &str, updated: &str, holds: Option<Holds>, settled: bool| {
        let mut asked = false;
        let answer = memo_read_with(
            &path,
            now,
            Some(&listed(head, updated)),
            |_| holds.clone(),
            || {
                asked = true;
                Some((ready(7, head), settled))
            },
        );
        assert_eq!(answer, Some(ready(7, head)));
        asked
    };
    let clear = || Some(Holds::default());
    assert!(reads(at, "a", "t1", clear(), false));
    assert!(reads(at, "a", "t1", clear(), true), "unsettled is not kept");
    assert!(!reads(at + 1, "a", "t1", clear(), true), "a restart");
    assert!(reads(at, "b", "t1", clear(), true), "a new head");
    assert!(reads(at, "b", "t2", clear(), true), "a changed PR");
    assert!(reads(at, "b", "t2", Some(freeze("f1")), true), "a freeze");
    assert!(!reads(at, "b", "t2", Some(freeze("f1")), true));
    assert!(reads(at, "b", "t2", clear(), true), "the freeze is lifted");
    assert!(reads(at, "b", "t2", None, true), "a hold nobody could read");
    assert!(reads(at, "b", "t2", clear(), true), "and it saved nothing");
    assert!(reads(at + MEMO_MAX_MS, "b", "t2", clear(), true), "an hour");
    std::fs::write(&path, "{\"head\": \"b\", \"upd").unwrap();
    assert!(reads(at, "b", "t2", clear(), true), "a damaged file");
    assert!(path.exists());
    sends(home, at, &HashSet::new(), &[]);
    assert!(!path.exists(), "a closed PR drops its saved read");
}

/// A PR whose body names a merge hold leaves the open set the way a draft
/// does, loses its clock, and starts a fresh one when the words go. The
/// order "do not merge" holds a PR the same way. The phrase "merge hold"
/// inside a sentence does not.
fn body_hold_drops_the_clock(home: &AgentsHome, t0: i64) {
    let row = |number: u64, draft: bool, body: Option<&str>| json!({"number": number, "draft": draft, "body": body});
    let listing = |body: &str| {
        open_prs(
            vec![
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
            ],
            "o/docs",
            &mut |_, _| false,
            &mut |_, _| false,
        )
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
    paired_code_pr_holds_the_docs_pr();
}

/// A docs PR whose body names an open code PR in another repo leaves the
/// open set, and returns once that code PR merges or closes. The code PR's
/// own `Docs:` line, a same-repo `#n` and a PR in the same repo name no
/// pair.
fn paired_code_pr_holds_the_docs_pr() {
    let body = "Docs for o/code#543 and https://github.com/o/other/pull/9.\nDocs: o/docs#3\nSee #4 and docs#5.";
    assert_eq!(
        paired_code_refs(body, "o/docs"),
        vec![("o/code".to_string(), 543), ("o/other".to_string(), 9)]
    );
    assert_eq!(
        paired_code_refs("Pairs with `code#7`.", "O/docs"),
        vec![("o/code".to_string(), 7)]
    );
    assert!(paired_code_refs("Docs: o/docs#3", "o/code").is_empty());
    let pulls = || {
        vec![
            json!({"number": 1, "draft": false, "body": "Pairs with o/code#543"}),
            json!({"number": 2, "draft": false, "body": "Docs: o/docs#1"}),
        ]
    };
    let mut asked = Vec::new();
    let waiting = open_prs(
        pulls(),
        "o/docs",
        &mut |slug, n| {
            asked.push((slug.to_string(), n));
            true
        },
        &mut |_, _| panic!("a body with a PR ref asks no branch"),
    );
    assert_eq!(waiting, HashSet::from([2]));
    assert_eq!(asked, vec![("o/code".to_string(), 543)]);
    let merged = open_prs(pulls(), "o/docs", &mut |_, _| false, &mut |_, _| false);
    assert_eq!(merged, HashSet::from([1, 2]));
    branch_only_body_pairs_by_branch();
}

/// A body that names only the code repo's branch, the shape a docs PR in the
/// docs repo used.
/// The branch pairs through one read, the PR leaves the open set while the
/// code PR stands, and returns once it merges or never opened. A branch
/// without a repo, a non-`feature/` token and the own repo pair nothing.
fn branch_only_body_pairs_by_branch() {
    let body = "Documents the table from fnodotdev/fno branch feature/x-259c-fleet-signal-week: help repeats.";
    assert_eq!(
        paired_code_branches(body, "footnote-sh/fno-web"),
        vec![(
            "fnodotdev/fno".to_string(),
            "feature/x-259c-fleet-signal-week".to_string()
        )]
    );
    assert!(paired_code_branches("branch feature/x-1", "o/docs").is_empty());
    assert!(
        paired_code_branches("Edits docs/page.mdx for feature/x-1", "o/docs").is_empty(),
        "a file path is not a repo"
    );
    assert!(paired_code_branches("o/code branch main", "o/docs").is_empty());
    assert!(paired_code_branches("o/docs branch feature/x-1", "o/docs").is_empty());
    assert!(paired_code_branches("Docs: o/code feature/x-1", "o/docs").is_empty());
    let pulls = || vec![json!({"number": 1, "draft": false, "body": body})];
    let mut asked = Vec::new();
    let open = open_prs(
        pulls(),
        "footnote-sh/fno-web",
        &mut |_, _| panic!("no PR ref"),
        &mut |slug, branch| {
            asked.push((slug.to_string(), branch.to_string()));
            true
        },
    );
    assert!(open.is_empty(), "an open code PR holds the docs PR");
    assert_eq!(asked.len(), 1, "one read per unpaired docs PR");
    let freed = open_prs(
        pulls(),
        "footnote-sh/fno-web",
        &mut |_, _| true,
        &mut |_, _| false,
    );
    assert_eq!(freed, HashSet::from([1]));
}

/// The comment sight end to end, three phases. Phase one: a live order
/// records the hold once through the runner seam and the PR stays quiet -
/// no clock, no mail, no phone; the standing row re-records nothing, and an
/// order-free pass clocks the PR from zero. Phase two: withdrawal is the
/// released row, not the comment text, so a consumed order over a released
/// row clocks the PR again and alarms at 2h, and the stale comment never
/// re-records. Phase three: a newer order after a release re-records the
/// hold and drops the clock. Each phase turns red on the unfixed alarm. One
/// declaration on purpose: scope G3 caps this directory's net test
/// declarations at 1.
#[test]
fn a_comment_order_holds_the_alarm_until_its_row_releases() {
    let row = |id: i64, body: &str| json!({"id": id, "body": body});
    assert_eq!(
        newest_order_id(vec![
            row(1, "A plain review note."),
            row(2, "Do not merge this version."),
            row(3, "The text reads well now, thank you."),
        ]),
        Some(2),
        "the order's id wins over later plain rows"
    );
    assert_eq!(
        newest_order_id(vec![row(9, "All good from here.")]),
        None,
        "no order names no sight"
    );
    assert_eq!(newest_order_id(vec![]), None, "an empty thread is no sight");
    assert_eq!(
        newest_order_id(vec![json!([
            row(1, "A plain note."),
            row(4, "Do not merge this version."),
        ])]),
        Some(4),
        "slurped pages flatten before the parse"
    );
    // Phase one: a live order records the hold once and the PR stays
    // quiet; the standing row re-records nothing.
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let open: HashSet<u64> = [7].into();
    let reads = [ready(7, "abc")];
    let before: HashMap<u64, Sight> = [(
        7,
        Sight {
            order_id: Some(900),
            row_live: false,
        },
    )]
    .into();
    let after: HashMap<u64, Sight> = [(
        7,
        Sight {
            order_id: Some(900),
            row_live: true,
        },
    )]
    .into();
    let decides: RefCell<Vec<Vec<String>>> = Default::default();
    let mails: RefCell<Vec<(String, String)>> = Default::default();
    let phones: RefCell<u32> = Default::default();
    let t0 = 1_000_000;
    sighted_pass(&home, t0, &open, &reads, &before, &decides, &mails, &phones);
    {
        let decides = decides.borrow();
        assert_eq!(decides.len(), 1, "the hold records exactly once");
        let call = decides.first().expect("one decide call");
        assert_eq!(
            call.get(3).map(String::as_str),
            Some("pr-hold:o/r#7"),
            "the hold names the PR"
        );
        assert!(
            call.get(4)
                .is_some_and(|s| s.starts_with("do not merge this pull request")),
            "the decision carries the order words"
        );
    }
    assert!(mails.borrow().is_empty(), "a comment-held PR sends no mail");
    assert_eq!(*phones.borrow(), 0, "a comment-held PR phones nobody");
    assert!(
        !file(&home, "o/r", 7).exists(),
        "a comment-held PR carries no clock"
    );
    let cursor: OrderCursor =
        serde_json::from_slice(&std::fs::read(&order_file(&home, "o/r", 7)).unwrap()).unwrap();
    assert_eq!(cursor.hold_comment_id, 900, "the order is consumed");
    for now in [t0 + RAISE_AFTER_MS, t0 + RAISE_AFTER_MS + 60_000] {
        sighted_pass(&home, now, &open, &reads, &after, &decides, &mails, &phones);
    }
    assert_eq!(decides.borrow().len(), 1, "no duplicate record");
    assert!(
        mails.borrow().is_empty(),
        "a row-held PR sends no merge mail"
    );
    assert_eq!(*phones.borrow(), 0, "a row-held PR phones nobody");
    // Phase two: the hold releases, the thread unchanged. A consumed
    // order over a released row is a withdrawal: the PR clocks again,
    // alarms at 2h, and the stale comment re-records nothing.
    let released: HashMap<u64, Sight> = [(
        7,
        Sight {
            order_id: Some(900),
            row_live: false,
        },
    )]
    .into();
    let t1 = t0 + RAISE_AFTER_MS + 120_000;
    sighted_pass(
        &home, t1, &open, &reads, &released, &decides, &mails, &phones,
    );
    sighted_pass(
        &home,
        t1 + RAISE_AFTER_MS,
        &open,
        &reads,
        &released,
        &decides,
        &mails,
        &phones,
    );
    assert_eq!(
        decides.borrow().len(),
        1,
        "the stale order re-records nothing"
    );
    assert_eq!(mails.borrow().len(), 1, "the withdrawn PR alarms at 2h");
    assert_eq!(*phones.borrow(), 1, "the phone notice fires at 2h");
    let seen: Seen =
        serde_json::from_slice(&std::fs::read(&file(&home, "o/r", 7)).unwrap()).unwrap();
    assert_eq!(seen.ready_since_ms, t1, "the clock restarted at withdrawal");
    // Phase three: a newer order re-records the hold and drops the clock.
    let newer: HashMap<u64, Sight> = [(
        7,
        Sight {
            order_id: Some(950),
            row_live: false,
        },
    )]
    .into();
    sighted_pass(
        &home,
        t1 + RAISE_AFTER_MS + 60_000,
        &open,
        &reads,
        &newer,
        &decides,
        &mails,
        &phones,
    );
    assert_eq!(
        decides.borrow().len(),
        2,
        "the newer order re-records the hold"
    );
    let cursor: OrderCursor =
        serde_json::from_slice(&std::fs::read(&order_file(&home, "o/r", 7)).unwrap()).unwrap();
    assert_eq!(cursor.hold_comment_id, 950, "the newer order is consumed");
    assert!(
        !file(&home, "o/r", 7).exists(),
        "the clock drops on the new order"
    );
    assert!(
        mails.borrow().len() == 1 && *phones.borrow() == 1,
        "the re-held PR adds no alarm of its own"
    );
}

fn team(scope: &str, holder_session: &str) -> crate::territory::Team {
    crate::territory::Team {
        scope: scope.to_string(),
        level: 0,
        holder: "lead".to_string(),
        holder_session: Some(holder_session.to_string()),
    }
}

#[test]
fn route_recipients_prefers_a_covering_lead_and_never_spends_the_owner_lookup() {
    let teams = [team("fno", "lead-sid")];
    let out = route_recipients(&teams, Some("fno"), || {
        panic!("a covering lead never needs the PR owner")
    });
    assert_eq!(out, vec!["lead-sid".to_string()]);
}

#[test]
fn route_recipients_falls_back_to_the_pr_owner_with_no_covering_lead() {
    let out = route_recipients(&[], Some("fno"), || Some("owner-sid".to_string()));
    assert_eq!(out, vec!["owner-sid".to_string()]);
}

#[test]
fn route_recipients_mails_nobody_with_no_lead_and_no_owner() {
    let out = route_recipients(&[], Some("fno"), || None);
    assert!(out.is_empty());
}

fn worker_row(
    name: &str,
    node: Option<&str>,
    sid: &str,
    status: crate::AgentStatus,
) -> crate::state::RegistryEntry {
    crate::state::RegistryEntry {
        name: name.to_string(),
        node: node.map(str::to_string),
        harness_session_id: Some(sid.to_string()),
        status,
        ..Default::default()
    }
}

#[test]
fn pr_owner_from_entries_names_the_live_row_bound_to_the_pr_node() {
    let node = json!({"id": "x-aaaa", "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"});
    let registry = crate::state::Registry {
        entries: vec![
            worker_row("w1", Some("x-aaaa"), "owner-sid", crate::AgentStatus::Live),
            worker_row("w2", Some("x-bbbb"), "other-sid", crate::AgentStatus::Live),
        ],
        ..Default::default()
    };
    assert_eq!(
        pr_owner_from_entries(&[node], &registry, "o/r", 7),
        Some("owner-sid".to_string())
    );
}

#[test]
fn pr_owner_from_entries_is_none_with_no_live_row_on_the_node() {
    let node = json!({"id": "x-aaaa", "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"});
    let registry = crate::state::Registry {
        entries: vec![worker_row(
            "w1",
            Some("x-aaaa"),
            "owner-sid",
            crate::AgentStatus::Exited,
        )],
        ..Default::default()
    };
    assert_eq!(pr_owner_from_entries(&[node], &registry, "o/r", 7), None);
}

#[test]
fn pr_owner_from_entries_is_none_on_an_ambiguous_carrier() {
    let nodes = [
        json!({"id": "x-aaaa", "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"}),
        json!({"id": "x-bbbb", "pr_number": 7, "pr_url": "https://github.com/o/r/pull/7"}),
    ];
    let registry = crate::state::Registry {
        entries: vec![worker_row(
            "w1",
            Some("x-aaaa"),
            "owner-sid",
            crate::AgentStatus::Live,
        )],
        ..Default::default()
    };
    assert_eq!(pr_owner_from_entries(&nodes, &registry, "o/r", 7), None);
}

#[test]
fn pr_owner_from_entries_is_none_with_no_carrier() {
    let registry = crate::state::Registry::default();
    assert_eq!(pr_owner_from_entries(&[], &registry, "o/r", 7), None);
}
