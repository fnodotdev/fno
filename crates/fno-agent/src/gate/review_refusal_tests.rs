use super::*;
use crate::hook::permission_denied::{is_refusal, merge_call, refused_step, reviewed_pr, Target};
use serde_json::json;

const REPO: &str = "github.com/o/r";

fn log(journal: &Path, at: i64, kind: &str, data: serde_json::Value) {
    let ts = chrono::DateTime::from_timestamp(at, 0).unwrap();
    let ts = ts.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let row = json!({"ts": ts, "type": kind, "source": "hook", "data": data});
    crate::event_store::append_envelope(journal, &row.to_string(), None).unwrap();
}

/// From the refused command to the lift: what counts as a refusal, whom it
/// stops, and the two things that end it.
#[test]
fn a_refused_record_stops_other_sessions_until_a_new_review_or_the_user() {
    // Only a call that runs the step counts, in the checkout it names. One
    // that reads and records is a refused record.
    let cwd = Path::new("/w");
    let run = "cd /repo && bash skills/review/scripts/emit-attestation.sh code-review pass";
    let step = |command: &str| refused_step(command, cwd);
    assert_eq!(step(run), Some((Refused::Record, "/repo".into())));
    let paired = "fno do review read; bash x/emit-attestation.sh peer --repo-root /docs | tail -1";
    assert_eq!(step(paired), Some((Refused::Record, "/docs".into())));
    let read = "cd /repo && fno do review read | head -50";
    assert_eq!(step(read), Some((Refused::Review, "/repo".into())));
    for mention in [
        "fno mail send lead \"bash emit-attestation.sh was refused\"",
        "sed -n 1,9p skills/review/scripts/emit-attestation.sh",
        "bash skills/review/scripts/emit-attestation.sh --help",
        "fno do review read --print-branch",
    ] {
        assert_eq!(step(mention), None, "{mention}");
    }
    assert_eq!(reviewed_pr("fno:review", "medium --comment"), Some(None));
    let named = Some(Some("498".to_string()));
    assert_eq!(reviewed_pr("fno:review", "498 --comment"), named);
    assert_eq!(reviewed_pr("fno:review", "research brief.md"), None);
    assert_eq!(reviewed_pr("fno:ship", "pr create"), None);
    assert!(is_refusal("[Undermining Oversight]"));
    assert!(!is_refusal(
        "Auto mode could not evaluate this action: no answer"
    ));
    assert!(!is_refusal("Classifier unavailable"));

    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let state = |head, allowed| standing_with(&journal, REPO, "b", head, |_| Ok(allowed));
    let pass = |session: &str, head: &str| json!({"reviewer": "code-review", "verdict": "pass", "repo": REPO, "branch": "b", "head_sha": head, "session_id": "t", "attester_session_id": session});
    log(&journal, 50, "review_attestation", pass("other", "h1"));
    log(
        &journal,
        100,
        EVENT,
        json!({"repo": REPO, "branch": "b", "session_id": "me", "head_sha": "h2", "node": ""}),
    );

    let refusal = |session, pass, read_at_ms| {
        let emit = Emit {
            session,
            pass,
            read_at_ms,
        };
        emit_refusal(state(None, None), &emit, REPO, "b")
    };
    // Another session never records, a fail included. The refused one may
    // report a fail, and may pass only after a later read of the diff.
    assert!(refusal("other", false, Some(200_000)).is_some());
    assert!(refusal("me", true, None).is_some());
    assert!(refusal("me", true, Some(100_000)).is_some());
    assert_eq!(refusal("me", true, Some(100_001)), None);
    assert_eq!(refusal("me", false, None), None);

    // The Stop text names the refusal and the user, never the record command.
    let hold = stop_text(state(Some("h2"), None), "b").unwrap();
    // A run that ends green and unreviewed prints the refusal and no more.
    let done = unreviewed_message(7, Some(&hold), "1 more reviewer");
    assert_eq!(done, hold.text());
    let done = unreviewed_message(7, None, "none");
    assert!(
        done.ends_with("; merge by hand or after a review."),
        "{done}"
    );
    assert_eq!(arm_withheld_reason(Some(&hold)), hold.text());
    assert!(arm_withheld_reason(None).ends_with("or merge by hand"));
    let stop = no_signal_text(Some(hold), "continue working");
    assert!(stop.contains("refused a review record on b."), "{stop}");
    assert!(stop.contains("Only the user can lift this"), "{stop}");
    assert!(stop.contains("on=\"user\""), "{stop}");
    for banned in ["emit-attestation", "fno do review", "fno:review", "lead"] {
        assert!(!stop.contains(banned), "{banned}: {stop}");
    }
    assert_eq!(over_stop_reason(Some(&stop), stop.clone()), stop);
    let red = over_stop_reason(Some(&stop), "CI red".into());
    assert_eq!(red, format!("{stop} CI red"));
    assert_eq!(stop_text(state(Some("h1"), None), "b"), None);

    // The merge waits at a head with no record, not at one recorded before.
    assert_eq!(state(Some("h2"), None).unwrap().len(), 1);
    assert!(state(Some("h1"), None).unwrap().is_empty());

    // The user's word lifts it when it is later. An agent's word does not.
    let answer = |ts: &str, lane: &str, text: &str| json!({"subject": "s", "ts": ts, "lane": lane, "lifecycle": "live", "decision": text, "proven": true});
    let ruling = |answers: &[serde_json::Value]| {
        allowed_in(json!({"decisions": answers}).to_string().as_bytes(), "s").unwrap()
    };
    let (early, late) = ("1970-01-01T00:02:00Z", "1970-01-01T00:03:00Z");
    let allow = answer(early, "user", "Allow the record");
    let keep = answer(late, "user", "Keep it refused");
    assert_eq!(ruling(&[answer(early, "agent", "Allow the record")]), None);
    assert_eq!(ruling(&[allow.clone(), keep]), None);
    assert!(state(None, ruling(&[allow])).unwrap().is_empty());
    assert_eq!(state(None, Some(99_000)).unwrap().len(), 1);

    // The refused session's own later pass lifts it for everybody.
    log(&journal, 130, "review_attestation", pass("me", "h2"));
    assert!(state(None, None).unwrap().is_empty());

    // A refused review is not lifted by the session that asked for it, with a
    // new read and a pass or without. Only the user lifts it.
    let review = json!({"repo": REPO, "branch": "b", "session_id": "me", "refused": "review"});
    log(&journal, 140, EVENT, review);
    log(&journal, 150, "review_attestation", pass("me", "h3"));
    assert!(refusal("me", true, Some(i64::MAX)).is_some());
    assert_eq!(refusal("me", false, None), None);
    assert_eq!(state(Some("h3"), None).unwrap().len(), 1);
    assert!(state(Some("h3"), Some(140_001)).unwrap().is_empty());

    // A log that cannot be read refuses.
    let emit = Emit {
        session: "me",
        pass: true,
        read_at_ms: Some(i64::MAX),
    };
    assert!(emit_refusal(Err(Unread::Row), &emit, REPO, "b").is_some());
    // A failed read asks for nobody and parks nothing, and the advice stays.
    let failed = stop_text(Err(Unread::Row), "b").unwrap();
    let why = arm_withheld_reason(Some(&failed));
    assert!(why.ends_with(failed.text()), "{why}");
    assert!(
        !why.contains("merge by hand") && !why.contains("re-run"),
        "{why}"
    );
    let done = unreviewed_message(7, Some(&failed), failed.text());
    assert!(
        done.ends_with("works. Not mergeable by the autonomous path (DoneUnreviewed)."),
        "{done}"
    );
    let unread = no_signal_text(stop_text(Err(Unread::Row), "b"), "continue working");
    assert!(unread.contains("could not be read"), "{unread}");
    assert!(unread.ends_with(" continue working"), "{unread}");
    for banned in ["Only the user", "on=\"user\""] {
        assert!(!unread.contains(banned), "{banned}: {unread}");
    }
}

/// A refusal in another machine's log is known here only by its line on the
/// PR. The line holds the merge, and nothing but the user's later answer on
/// this machine lifts it.
#[test]
fn a_line_on_the_pr_holds_the_merge_when_this_log_has_no_such_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let refusal = |session: &str| Refusal {
        session: session.into(),
        refused: Refused::Record,
        at_ms: 100_000,
    };
    let line = refusal("there").pr_line(REPO, "b");
    assert!(!line.contains("there"));

    struct Seen<'a> {
        body: &'a str,
        count: Option<u64>,
        comments: Result<serde_json::Value, Unread>,
        login: Option<&'a str>,
        allowed: Option<i64>,
    }
    let none = || Seen {
        body: "",
        count: Some(1),
        comments: Ok(json!([])),
        login: Some("Us"),
        allowed: None,
    };
    let by = |login: &str, text: &str| Ok(json!([{"body": text, "user": {"login": login}}]));
    let probe = |seen: Seen| {
        let facts = PrFacts {
            url: "https://github.com/o/r/pull/7".into(),
            head_ref: "b".into(),
            head_sha: "h".into(),
            body: Some(seen.body.into()),
            comments: seen.count,
            ..Default::default()
        };
        let read = |slug: &str| {
            assert_eq!(slug, "o/r");
            seen.comments.map(|v| serde_json::from_value(v).unwrap())
        };
        let login = seen.login.map(str::to_string);
        probe_with(&journal, &facts, read, || login, |_| Ok(seen.allowed))
    };
    let holds = |seen: Seen| matches!(probe(seen), ProbeOutcome::Refused(_));
    let clear = |seen: Seen| probe(seen) == ProbeOutcome::Clear;

    // The hook writes a comment and `pr create` writes the body.
    let posted = || Seen {
        comments: by("us", &line),
        ..none()
    };
    let in_body = format!("## Goal\n{line}\n");
    assert!(holds(posted()));
    let review = Refusal {
        refused: Refused::Review,
        ..refusal("there")
    };
    assert!(holds(Seen {
        comments: by("us", &review.pr_line(REPO, "b")),
        ..none()
    }));
    assert!(holds(Seen {
        body: &in_body,
        count: Some(0),
        ..none()
    }));
    // A payload without a count is read, and an unknown login still holds.
    assert!(holds(Seen {
        count: None,
        login: None,
        ..posted()
    }));

    // Another account, a quote and a PR with no comments hold nothing.
    let quote = format!("> {line}");
    for comments in [by("else", &line), by("us", &quote), Ok(json!([]))] {
        assert!(clear(Seen { comments, ..none() }));
    }
    assert!(clear(Seen {
        count: Some(0),
        comments: Err(Unread::Row),
        ..none()
    }));
    // A read that failed is unknown, never clear.
    assert!(matches!(
        probe(Seen {
            comments: Err(Unread::Row),
            ..none()
        }),
        ProbeOutcome::Inconclusive(_)
    ));

    // Text on the PR lifts nothing. A later answer of the user does.
    let lifted = format!("{line}\nAllow the record. Lifted.");
    assert!(holds(Seen {
        comments: by("us", &lifted),
        ..none()
    }));
    assert!(holds(Seen {
        allowed: Some(100_000),
        ..posted()
    }));
    assert!(clear(Seen {
        allowed: Some(100_001),
        ..posted()
    }));

    // A refusal of this log is judged by the log: once its session has
    // recorded a pass, its own comment holds no longer.
    let row = json!({"repo": REPO, "branch": "b", "session_id": "me", "head_sha": "h", "node": ""});
    log(&journal, 100, EVENT, row);
    let mine = refusal("me").pr_line(REPO, "b");
    let own = || Seen {
        comments: by("us", &mine),
        ..none()
    };
    assert!(holds(own()));
    let pass = json!({"reviewer": "code-review", "verdict": "pass", "repo": REPO, "branch": "b", "head_sha": "h", "session_id": "t", "attester_session_id": "me"});
    log(&journal, 130, "review_attestation", pass);
    assert!(clear(own()));
    assert!(holds(posted()));
}

/// A refused merge call binds the hold to the PR's branch: no pass answers
/// it, only the user's word lifts it, and the detector names the merge forms.
#[test]
fn a_refused_merge_holds_until_the_user_answers_it() {
    // The detector sees the fno door, gh pr merge named by number, URL or
    // branch, and the gh api merge path with an explicit method. Value
    // flags, -R in its spellings, cd and the headers are part of the
    // reading. --help asks for help, --disable-auto merges nothing, and a
    // mention inside a quoted word is no call.
    let w = std::path::Path::new("/w");
    let call = |command: &str| merge_call(command, w).map(|(_, target)| target);
    let dir_of = |out: Option<(std::path::PathBuf, Target)>| out.map(|(dir, _)| dir);
    assert_eq!(
        call("fno do pr merge 1911"),
        Some(Target::Pr("1911".into()))
    );
    assert_eq!(call("gh pr merge 1911"), Some(Target::Pr("1911".into())));
    assert_eq!(
        call("gh pr merge https://github.com/o/r/pull/1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh pr merge 1911 -R o/r"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh pr merge 1911 --repo o/r"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh pr merge --repo=o/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh pr merge -R=o/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    // The value can ride attached, and a github.com host before the slug
    // drops.
    assert_eq!(
        call("gh pr merge -Ro/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh pr merge -R github.com/o/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(call("gh pr merge"), Some(Target::Checkout));
    // gh itself refuses a merge that names a repo and no PR.
    assert_eq!(call("gh pr merge -R o/r"), None);
    assert_eq!(
        call("gh pr merge --squash --delete-branch"),
        Some(Target::Checkout)
    );
    assert_eq!(
        call("gh pr merge --match-head-commit abc 1911"),
        Some(Target::Pr("1911".into()))
    );
    assert_eq!(
        call("gh pr merge -b hi 1911"),
        Some(Target::Pr("1911".into()))
    );
    assert_eq!(
        call("gh pr merge feature/x"),
        Some(Target::Branch(None, "feature/x".into()))
    );
    // The branch merge carries the repo -R names.
    assert_eq!(
        call("gh pr merge feature/x -R o/r"),
        Some(Target::Branch(Some("o/r".into()), "feature/x".into()))
    );
    // A GET asks whether the PR is already merged; only an explicit PUT
    // merges.
    assert_eq!(call("gh api repos/o/r/pulls/1911/merge"), None);
    assert_eq!(
        call("gh api -X PUT repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh api -XPUT repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh api --method PUT repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh api --method=PUT repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    // A -H header carries slashes; the first word that parses is the path.
    assert_eq!(
        call("gh api -H \"Accept: application/vnd.github+json\" -X PUT repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh api -X PUT https://api.github.com/repos/o/r/pulls/1911/merge"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("gh api -X PUT repos/{owner}/{repo}/pulls/1911/merge"),
        Some(Target::Pr("1911".into()))
    );
    assert_eq!(
        call("fno do pr merge o/r#1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("fno do pr merge --gh-read-secs 5 1911"),
        Some(Target::Pr("1911".into()))
    );
    assert_eq!(
        call("fno do pr merge --flow-ceiling-secs=9 --repo o/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    assert_eq!(
        call("fno do pr merge --repo=o/r 1911"),
        Some(Target::Pr("https://github.com/o/r/pull/1911".into()))
    );
    // cd names the checkout whose repo reads the PR. An absolute cd
    // re-roots, as the shell's own cd does.
    assert_eq!(
        dir_of(merge_call("cd /tmp/o && gh pr merge 1911", w)),
        Some(std::path::PathBuf::from("/tmp/o"))
    );
    for no_call in [
        "gh pr merge --help",
        "fno do pr merge 1911 --help",
        "gh api --help",
        "gh api -X PUT repos/o/r/pulls/1911",
        "gh pr merge --disable-auto",
        "gh pr create --title t",
        "fno do pr status 1911",
        "echo \"gh pr merge 1911\"",
        "fno mail send lead \"gh pr merge 1911 was refused\"",
    ] {
        assert_eq!(call(no_call), None, "{no_call}");
    }

    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("events.jsonl");
    let state = |head, allowed| standing_with(&journal, REPO, "b", head, |_| Ok(allowed));
    let pass = |session: &str, head: &str| json!({"reviewer": "code-review", "verdict": "pass", "repo": REPO, "branch": "b", "head_sha": head, "session_id": "t", "attester_session_id": session});
    log(&journal, 50, "review_attestation", pass("other", "h1"));
    log(
        &journal,
        100,
        EVENT,
        json!({"repo": REPO, "branch": "b", "session_id": "me", "head_sha": "h2", "refused": "merge", "node": ""}),
    );

    // The hold stands at every head: a pass recorded before it answers a
    // record, never a merge, and the refused session's own pass lifts
    // nothing.
    assert_eq!(state(Some("h2"), None).unwrap().len(), 1);
    assert_eq!(state(Some("h1"), None).unwrap().len(), 1);
    assert_eq!(state(None, None).unwrap().len(), 1);
    log(&journal, 130, "review_attestation", pass("me", "h2"));
    assert_eq!(state(None, None).unwrap().len(), 1);

    // The merge hold binds no record gate: while it stands, another session
    // may still record a pass.
    let emit = Emit {
        session: "other",
        pass: true,
        read_at_ms: Some(200_000),
    };
    assert_eq!(emit_refusal(state(None, None), &emit, REPO, "b"), None);

    // The user's word lifts it when it is later. An agent's word, an earlier
    // word, and a pass do not.
    let ts = |at: i64| {
        chrono::DateTime::from_timestamp(at, 0)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let answer = |at: String, lane: &str, text: &str| json!({"subject": "s", "ts": at, "lane": lane, "lifecycle": "live", "decision": text, "proven": true});
    let ruling = |answers: &[serde_json::Value]| {
        allowed_in(json!({"decisions": answers}).to_string().as_bytes(), "s").unwrap()
    };
    assert_eq!(ruling(&[answer(ts(140), "agent", "Allow the merge")]), None);
    assert_eq!(state(None, Some(99_000)).unwrap().len(), 1);
    assert!(
        state(None, ruling(&[answer(ts(140), "user", "Allow the merge")]))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_answer_retired_by_a_ruling_on_another_subject_still_allows() {
    let here = "review-refused:github.com/o/r#feature/x-c844";
    let row = |id: &str, subject: &str, lifecycle: &str, by: Option<&str>, text: &str| {
        json!({"decision_id": id, "subject": subject, "superseded_by": by, "lane": "user",
               "lifecycle": lifecycle, "proven": true, "ts": format!("1970-01-01T00:0{}:00Z", &id[4..]),
               "decision": text})
    };
    let ruling = |rows: &[serde_json::Value], truncated: Option<bool>| {
        let payload = json!({"decisions": rows, "truncated": truncated, "damaged": 0});
        allowed_in(payload.to_string().as_bytes(), here).unwrap()
    };
    let allow = row(
        "D4501",
        here,
        "superseded",
        Some("D4458"),
        "Allow it to merge.",
    );
    assert_eq!(ruling(&[allow.clone()], Some(false)), Some(60_000));
    // An unread field or an unwhole read leaves the refusal standing.
    assert_eq!(ruling(&[allow.clone()], None), None);
    assert_eq!(ruling(&[allow.clone()], Some(true)), None);
    let unnamed = row("D4501", here, "superseded", None, "Allow it to merge.");
    assert_eq!(ruling(&[unnamed], Some(false)), None);
    let elsewhere = row(
        "D4501",
        "review-refused:github.com/o/r#x",
        "live",
        None,
        "Allow it.",
    );
    assert_eq!(ruling(&[elsewhere], Some(false)), None);
    // Replaced on its own subject, retracted or expired, it never counts.
    let keep = row("D4502", here, "live", None, "Keep it refused.");
    let replaced = row(
        "D4501",
        here,
        "superseded",
        Some("D4502"),
        "Allow it to merge.",
    );
    assert_eq!(ruling(&[keep, replaced], Some(false)), None);
    let agent = json!({"decision_id": "D4502", "subject": here, "lane": "agent",
                       "lifecycle": "live", "ts": "1970-01-01T00:02:00Z", "decision": "Allow"});
    let replaced = row(
        "D4501",
        here,
        "superseded",
        Some("D4502"),
        "Allow it to merge.",
    );
    assert_eq!(ruling(&[agent, replaced], Some(false)), None);
    // Its superseder of record is the newest; an older one on this subject
    // still ends it.
    let agent = json!({"decision_id": "D4502", "subject": here, "lane": "agent",
                       "lifecycle": "live", "ts": "1970-01-01T00:02:00Z", "decision": "Allow",
                       "supersedes": "D4501"});
    let retold = row(
        "D4501",
        here,
        "superseded",
        Some("D4458"),
        "Allow it to merge.",
    );
    assert_eq!(ruling(&[agent, retold], Some(false)), None);
    for gone in ["retracted", "expired"] {
        let answer = row("D4501", here, gone, None, "Allow it to merge.");
        assert_eq!(ruling(&[answer], Some(false)), None);
    }
    // On the exact subject the newest answer decides.
    let later = row("D4503", here, "live", None, "Keep it refused.");
    assert_eq!(ruling(&[allow.clone(), later], Some(false)), None);
    // A newer Keep retired elsewhere still wins as the newest; one that
    // cannot be proven replaced elsewhere keeps the refusal.
    let older = row("D4500", here, "live", None, "Allow it to merge.");
    let keep = row(
        "D4503",
        here,
        "superseded",
        Some("D4458"),
        "Keep it refused.",
    );
    assert_eq!(ruling(&[older.clone(), keep.clone()], Some(false)), None);
    assert_eq!(ruling(&[older.clone(), keep], Some(true)), None);
    let unnamed = row("D4503", here, "superseded", None, "Keep it refused.");
    assert_eq!(ruling(&[older, unnamed], Some(false)), None);
}
