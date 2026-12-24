use super::*;
use std::path::PathBuf;

fn pull(head: Value, base: &str, association: &str) -> Value {
    json!({
        "head": {"repo": {"full_name": head}},
        "base": {"repo": {"full_name": base}},
        "author_association": association,
        "user": {"login": "someone"},
    })
}

#[test]
fn the_outside_predicate_tables_fork_association_cache_and_fails_closed() {
    let base = "fnodotdev/fno";
    let unread = |_: &str, _: &str| -> Permission {
        panic!("an owner-class or fork PR reads no permission")
    };
    // Same repo plus OWNER reads inside.
    assert_eq!(
        outside_reason(&pull(json!("fnodotdev/fno"), base, "OWNER"), &unread),
        Ok(None)
    );
    // A fork reads outside, naming the head repo.
    let fork = outside_reason(&pull(json!("stranger/footnote"), base, "OWNER"), &unread).unwrap();
    assert!(fork.is_some());
    // A deleted fork (null head repo) reads outside.
    let deleted = outside_reason(&pull(Value::Null, base, "OWNER"), &unread).unwrap();
    assert!(deleted.is_some());
    // A same-repo author outside the owner class is judged by write
    // access, never by the token's view of the association: an App
    // token reads a private org member as CONTRIBUTOR.
    let access = |p: &'static str| move |_: &str, _: &str| -> Permission { Ok(p.to_string()) };
    let contributor = pull(json!(base), base, "CONTRIBUTOR");
    assert_eq!(outside_reason(&contributor, &access("admin")), Ok(None));
    assert_eq!(outside_reason(&contributor, &access("write")), Ok(None));
    let reader = outside_reason(&contributor, &access("read")).unwrap();
    assert!(reader.is_some_and(|c| c.contains("holds read access")));
    let nonmember = outside_reason(&pull(json!(base), base, "NONE"), &access("none")).unwrap();
    assert!(nonmember.is_some());
    // An unreadable permission is an unreadable pull, never inside.
    let down = |_: &str, _: &str| -> Permission { Err(Unreadable("gh down".to_string())) };
    assert!(outside_reason(&contributor, &down).is_err());
    assert_eq!(
        permission_of(r#"{"permission":"admin","role_name":"admin"}"#),
        Ok("admin".to_string())
    );
    // No base repo is an unreadable pull, not an outside one.
    let no_base = json!({"head": {"repo": json!(base)}, "author_association": "OWNER"});
    assert!(outside_reason(&no_base, &unread).is_err());

    // A cache hit answers with no fetch; a corrupt file reads as a miss.
    let tmp = std::env::temp_dir().join(format!("pr-admission-test-{}", std::process::id()));
    let dir = tmp.join("cache");
    let _ = std::fs::remove_dir_all(&dir);
    let pr7 = facts(7);
    // A cache hit: the counting fetch must stay at zero.
    cache_fixture(
        &dir,
        7,
        Some(&json!({
            "head_repo": "stranger/footnote",
            "base_repo": "fnodotdev/fno",
            "author_association": "OWNER",
            "login": "stranger",
        })),
    );
    let calls = std::cell::RefCell::new(0usize);
    let count = |_: &str, _: u64| -> Result<Value, String> {
        *calls.borrow_mut() += 1;
        Ok(Value::Null)
    };
    let out = outside_pr_in(Some(dir.as_path()), &pr7, &count, &unread);
    assert_eq!(calls.into_inner(), 0);
    assert!(matches!(out, ProbeOutcome::Refused(reason) if reason.contains("stranger/footnote")));
    // A corrupt file reads as a miss: one fetch, then the facts are cached.
    std::fs::write(cache_path(&dir, "fnodotdev/fno", 7).unwrap(), "{not json").unwrap();
    let fork = pull(json!("stranger/footnote"), "fnodotdev/fno", "FIRST_TIMER");
    let out = outside_pr_in(Some(dir.as_path()), &pr7, &|_, _| Ok(fork.clone()), &unread);
    assert!(matches!(out, ProbeOutcome::Refused(_)));
    let cached = read_cached(&dir, "fnodotdev/fno", 7);
    assert_eq!(
        cached.and_then(|c| c.author_association),
        Some("FIRST_TIMER".to_string())
    );

    // Outside reads Refused whatever the law rows say; unreadable is Inconclusive.
    let tmp = std::env::temp_dir().join(format!("pr-admission-nc-{}", std::process::id()));
    let dir = tmp.join("cache");
    let _ = std::fs::remove_dir_all(&dir);
    // Any law rows at all admit nothing: outside is final.
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(8),
        &|_, _| Ok(pull(json!("stranger/footnote"), "fnodotdev/fno", "OWNER")),
        &unread,
    );
    assert!(matches!(out, ProbeOutcome::Refused(reason) if reason.contains("never merges")));
    // A fetch that fails reads Inconclusive, never Clear.
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(9),
        &|_, _| Err("gh down".to_string()),
        &unread,
    );
    assert!(matches!(out, ProbeOutcome::Inconclusive(e) if e.contains("gh down")));
    // A same-repo admin read as CONTRIBUTOR is Clear; the permission
    // joins the cache, so the second probe reads nothing.
    let admin = pull(json!("fnodotdev/fno"), "fnodotdev/fno", "CONTRIBUTOR");
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(11),
        &|_, _| Ok(admin.clone()),
        &access("admin"),
    );
    assert!(matches!(out, ProbeOutcome::Clear));
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(11),
        &|_, _| Err("no fetch".to_string()),
        &unread,
    );
    assert!(matches!(out, ProbeOutcome::Clear));
    // Facts past the TTL read as a miss, so a demotion reaches the gate.
    let aged = std::time::SystemTime::now() - 2 * ORIGIN_TTL;
    std::fs::File::options()
        .write(true)
        .open(cache_path(&dir, "fnodotdev/fno", 11).unwrap())
        .unwrap()
        .set_modified(aged)
        .unwrap();
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(11),
        &|_, _| Err("no fetch".to_string()),
        &unread,
    );
    assert!(matches!(out, ProbeOutcome::Inconclusive(e) if e.contains("no fetch")));
    // An unreadable permission is Inconclusive, never Clear.
    let out = outside_pr_in(
        Some(dir.as_path()),
        &facts(12),
        &|_, _| Ok(admin.clone()),
        &down,
    );
    assert!(matches!(out, ProbeOutcome::Inconclusive(e) if e.contains("gh down")));
    // A URL with no repository is Inconclusive.
    let no_slug = PrFacts {
        number: 10,
        url: "not-a-pr-url".to_string(),
        ..Default::default()
    };
    assert!(matches!(
        outside_pr_in(
            Some(dir.as_path()),
            &no_slug,
            &|_, _| Ok(Value::Null),
            &unread
        ),
        ProbeOutcome::Inconclusive(_)
    ));
}
fn decisions(rows: Vec<Value>) -> Vec<u8> {
    json!({"decisions": rows}).to_string().into_bytes()
}

fn row(decision: &str, authority: &str, id: &str) -> Value {
    json!({"decision": decision, "authority_source": authority, "decision_id": id})
}

fn cache_fixture(dir: &Path, pr: u64, body: Option<&Value>) -> PathBuf {
    let slug = "fnodotdev/fno";
    let path = cache_path(dir, slug, pr).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if let Some(v) = body {
        std::fs::write(&path, v.to_string()).unwrap();
    }
    path
}

fn facts(pr: u64) -> PrFacts {
    PrFacts {
        number: pr,
        url: format!("https://github.com/fnodotdev/fno/pull/{pr}"),
        ..Default::default()
    }
}

#[test]
fn the_pr_hold_row_reads_held_and_disarms_on_record() {
    // The read argv is subject-only: the lane filter is what hid the
    // specimen rows (D3376, D3379 are coord rows).
    assert_eq!(
        hold_read_args("o/r", 7),
        vec![
            "backlog".to_string(),
            "decisions".to_string(),
            "pr-hold:o/r#7".to_string(),
            "--json".to_string(),
        ]
    );
    assert_eq!(
        held(None),
        Err("the decisions read did not answer".to_string())
    );
    assert_eq!(
        held(Some(b"not json")),
        Err("malformed decisions payload".to_string())
    );
    assert_eq!(held(Some(&decisions(vec![]))), Ok(None));
    // Any authority at the subject holds: the specimens (D3376, D3379)
    // are coord-lane role rows. The subject is the identity.
    assert_eq!(
        held(Some(&decisions(vec![row(HOLD_DECISION, "agent", "d-1")]))),
        Ok(Some("d-1".to_string()))
    );
    assert_eq!(
        held(Some(&decisions(vec![row(
            "some other decision",
            "operator",
            "d-2"
        )]))),
        Ok(None)
    );
    assert_eq!(
        held(Some(&decisions(vec![row(
            HOLD_DECISION,
            "operator",
            "d-3"
        )]))),
        Ok(Some("d-3".to_string()))
    );

    // The specimen shapes: a role row whose text carries a rationale
    // after the hold phrase. The old exact-text, operator-only reader
    // read these as Clear, which is the bug.
    let specimen = |decision: &str| {
        decisions(vec![json!({
            "decision": decision,
            "authority_source": "role",
            "lane": "coord",
            "lifecycle": "live",
            "decision_id": "d-aa7a5d91",
        })])
    };
    assert_eq!(
        held(Some(&specimen(
            "do not merge this pull request: merging the 0.1.0 bump before a \
                 0.1.0 release lets fno doctor update build 0.1.0 from main"
        ))),
        Ok(Some("d-aa7a5d91".to_string()))
    );
    // Lifecycle table: unscoped (the store cannot prove the PR closed)
    // and unknown (the graph read failed) hold; expired, superseded and
    // retracted do not.
    let lifecycle_row = |lifecycle: &str| {
        decisions(vec![json!({
            "decision": HOLD_DECISION,
            "authority_source": "role",
            "lifecycle": lifecycle,
            "decision_id": "d-x",
        })])
    };
    assert_eq!(
        held(Some(&lifecycle_row("unscoped"))),
        Ok(Some("d-x".to_string()))
    );
    assert_eq!(
        held(Some(&lifecycle_row("unknown"))),
        Ok(Some("d-x".to_string()))
    );
    assert_eq!(held(Some(&lifecycle_row("expired"))), Ok(None));
    assert_eq!(held(Some(&lifecycle_row("superseded"))), Ok(None));
    assert_eq!(held(Some(&lifecycle_row("retracted"))), Ok(None));
    // A near spelling is not a hold.
    assert_eq!(
        held(Some(&decisions(vec![row(
            "do not merge this pull requests",
            "role",
            "d-near"
        )]))),
        Ok(None)
    );
    // A comma-joined rationale is still a hold.
    assert_eq!(
        held(Some(&specimen(
            "do not merge this pull request, the user owes the paint a look"
        ))),
        Ok(Some("d-aa7a5d91".to_string()))
    );

    // The setter decides who a wait on the hold is for.
    let set = |lane: &str, lifecycle: &str| {
        live_hold_of(
            serde_json::json!({"decisions": [{
                "decision": HOLD_DECISION, "lifecycle": lifecycle, "decision_id": "d-1",
                "lane": lane, "decided_by": "c94993f1",
                "session_provenance": {"session_id": "s-lead", "harness": "claude"}}]})
            .to_string()
            .as_bytes(),
        )
    };
    let hold = |setter| {
        Some(LiveHold {
            id: "d-1".into(),
            setter,
        })
    };
    assert_eq!(
        set("agent", "live"),
        hold(HoldSetter::Agent("s-lead".into()))
    );
    assert_eq!(set("user", "live"), hold(HoldSetter::User));
    assert_eq!(set("agent", "retracted"), None);
    // The card about a hold lives as long as the hold that it names.
    let stands = |lifecycle: &str, damaged: u64, id: &str| {
        let payload = serde_json::json!({"damaged": damaged, "decisions": [{
            "decision": HOLD_DECISION, "lifecycle": lifecycle, "decision_id": "d-1"}]});
        hold_stands_in(payload.to_string().as_bytes(), id)
    };
    assert_eq!(stands("live", 0, "d-1"), Some(true));
    assert_eq!(stands("superseded", 0, "d-1"), Some(false));
    assert_eq!(stands("live", 0, "d-2"), Some(false), "a new hold");
    assert_eq!(stands("superseded", 1, "d-1"), None, "a damaged store");
    assert_eq!(hold_stands_in(b"not json", "d-1"), None);

    // Recording a hold row at any authority disarms, drafts and
    // labels: five gh calls (the autoMergeRequest read, then the
    // disarm; the label is created first among the effects). A release
    // needs operator or role; any other decision or subject runs no
    // gh call.
    let seen = std::cell::RefCell::new(0usize);
    let gh = |args: &[&str]| -> Result<(bool, String), String> {
        *seen.borrow_mut() += 1;
        // The autoMergeRequest read answers armed for #7 (a real
        // auto-merge to disarm), unarmed for #12, and fails for #13;
        // every other pr view (the release path's headRefOid) refuses.
        if args.contains(&"view") && args.contains(&"autoMergeRequest") {
            if args.contains(&"13") {
                return Ok((false, "gh down".to_string()));
            }
            if args.contains(&"14") {
                // Armed, with a gh warning riding the combined output.
                return Ok((
                    true,
                    "{\"autoMergeRequest\": {\"mergeMethod\": \"SQUASH\"}}\nwarning: slow\n"
                        .to_string(),
                ));
            }
            if args.contains(&"12") {
                return Ok((true, r#"{"autoMergeRequest": null}"#.to_string()));
            }
            return Ok((
                true,
                r#"{"autoMergeRequest": {"mergeMethod": "SQUASH"}}"#.to_string(),
            ));
        }
        if args
            .first()
            .is_some_and(|a| *a == "pr" && args.contains(&"view"))
        {
            return Ok((false, "no view in tests".to_string()));
        }
        Ok((true, String::new()))
    };
    let out = after_record_with(
        &gh,
        "pr-hold:fnodotdev/fno#7",
        HOLD_DECISION,
        Some("operator"),
        false,
    );
    assert_eq!(*seen.borrow(), 5);
    assert!(
        out.is_some_and(|s| s.contains("disabled an armed auto-merge")
            && s.contains("converted fnodotdev/fno#7 to draft")
            && s.contains("labeled fnodotdev/fno#7 pr-hold"))
    );
    // A role-authored hold with a rationale fires the same four calls,
    // and so does an agent-authored one (a lead's `fno inbox decide`).
    *seen.borrow_mut() = 0;
    let out = after_record_with(
        &gh,
        "pr-hold:fnodotdev/fno#8",
        "do not merge this pull request: waits on the user's look",
        Some("role"),
        false,
    );
    assert_eq!(*seen.borrow(), 5);
    assert!(out.is_some_and(|s| s.contains("converted fnodotdev/fno#8 to draft")));
    *seen.borrow_mut() = 0;
    let out = after_record_with(&gh, "pr-hold:o/r#8", HOLD_DECISION, Some("agent"), false);
    assert_eq!(*seen.borrow(), 5);
    assert!(out.is_some_and(|s| s.contains("converted o/r#8 to draft")));
    // The armed claim stays honest in the other two arms: an unarmed
    // PR (nothing was ever armed) keeps the disarm call but prints no
    // auto-merge line, and a read that cannot answer stays silent.
    // Both still disarm, draft and label, five calls each.
    *seen.borrow_mut() = 0;
    let out = after_record_with(
        &gh,
        "pr-hold:o/r#12",
        HOLD_DECISION,
        Some("operator"),
        false,
    );
    assert_eq!(*seen.borrow(), 5);
    assert!(
        out.is_some_and(|s| s.contains("converted o/r#12 to draft") && !s.contains("auto-merge"))
    );
    *seen.borrow_mut() = 0;
    let out = after_record_with(
        &gh,
        "pr-hold:o/r#13",
        HOLD_DECISION,
        Some("operator"),
        false,
    );
    assert_eq!(*seen.borrow(), 5);
    assert!(
        out.is_some_and(|s| s.contains("converted o/r#13 to draft") && !s.contains("auto-merge"))
    );
    // A gh warning appended to a successful read must not hide an armed
    // auto-merge: the payload is the brace span, warnings ride after it.
    *seen.borrow_mut() = 0;
    let out = after_record_with(
        &gh,
        "pr-hold:o/r#14",
        HOLD_DECISION,
        Some("operator"),
        false,
    );
    assert_eq!(*seen.borrow(), 5);
    assert!(out
        .is_some_and(|s| s.contains("disabled an armed auto-merge")
            && s.contains("converted o/r#14 to draft")));
    *seen.borrow_mut() = 0;
    // A release restores ready, drops the label; the head view is the
    // third call and its stub failure skips the ci-required rerun. A
    // reasoned release fires the same three.
    *seen.borrow_mut() = 0;
    let out = after_record_with(&gh, "pr-hold:o/r#9", "release", Some("operator"), false);
    assert_eq!(*seen.borrow(), 3);
    assert!(out.is_some_and(|s| s.contains("marked o/r#9 ready")));
    let out = after_record_with(
        &gh,
        "pr-hold:o/r#9",
        "release: the look landed",
        Some("operator"),
        false,
    );
    assert_eq!(*seen.borrow(), 6);
    assert!(out.is_some_and(|s| s.contains("marked o/r#9 ready")));
    assert!(after_record_with(&gh, "pr-hold:o/r#7", "release", Some("agent"), false).is_none());
    // A queued release runs no gh call: it releases only once recorded.
    assert!(after_queue_with(&gh, "pr-hold:o/r#9", "release", Some("operator")).is_none());
    assert!(after_record_with(
        &gh,
        "node-subject-that-is-not-a-hold",
        HOLD_DECISION,
        Some("operator"),
        false
    )
    .is_none());
    assert_eq!(*seen.borrow(), 6);
    // An agent release that supersedes this PR's own hold row acts: the
    // door already refused any supersession the agent could not make, so
    // the gate reads the hold released and the label must follow. One that
    // names no hold here (false above) touches nothing.
    let out = after_record_with(&gh, "pr-hold:o/r#7", "release", Some("agent"), true);
    assert!(out.is_some_and(|s| s.contains("removed pr-hold from o/r#7")));
    // A gh failure still returns the manual lines.
    let out = after_record_with(
        &|_| Err("spawn failed".to_string()),
        "pr-hold:o/r#9",
        HOLD_DECISION,
        Some("operator"),
        false,
    );
    assert!(out
        .unwrap()
        .contains("gh pr merge 9 --repo o/r --disable-auto by hand"));
}
