use super::*;
use serde_json::json;

#[test]
fn path_matches_paint_skips_test_files_under_a_subtree() {
    let client = ["crates/fno/src/ui/client/**".to_string()];
    assert!(path_matches_paint(
        "crates/fno/src/ui/client/sideline.rs",
        &client
    ));
    for test_path in [
        "crates/fno/src/ui/client/tests/overlay_pad_tests.rs",
        "crates/fno/src/ui/client/tests/snapshots/a.snap",
        "crates/fno/src/ui/client/sideline_tests.rs",
        "crates/fno/src/ui/client/tests.rs",
    ] {
        assert!(!path_matches_paint(test_path, &client), "{test_path}");
    }
    // A name the user listed on purpose still counts, test word or not.
    assert!(path_matches_paint("tests.rs", &["tests.rs".to_string()]));
}

#[test]
fn a_paint_diff_of_comments_only_skips_the_look() {
    let comments = "@@ -1,2 +1,2 @@\n ctx\n-// a busy box\n+// a busy machine\n+\n";
    assert!(patch_is_comment_only("a.rs", comments));
    let code = "@@ -1 +1 @@\n-let a = \"box\"; // c\n+let a = \"machine\"; // c\n";
    assert!(!patch_is_comment_only("a.rs", code));
    let mixed = "@@ -1 +1 @@\n-// old\n+// new\n+draw();\n";
    assert!(!patch_is_comment_only("a.rs", mixed));
    // Only Rust files read as comments; an html `//` is script code.
    assert!(!patch_is_comment_only("page.html", comments));
    // An empty patch (binary, oversized) never releases the hold.
    assert!(!patch_is_comment_only("a.rs", ""));
}

#[test]
fn an_unreconciled_manifest_of_a_contract_node_holds() {
    // AC6's gate half: mocks would ship; the merge holds by code.
    let root = std::env::temp_dir().join(format!("x53c5-stub-{}", std::process::id()));
    std::fs::create_dir_all(root.join(".fno")).unwrap();
    let node = "x-test";
    std::fs::write(
        root.join(".fno").join(format!("stub-manifest-{node}.json")),
        r#"{"reconciled": false, "stubs": [{"stub_id": "a"}]}"#,
    )
    .unwrap();
    let blocker = stub_manifest_blocker(&root, node).expect("held");
    assert_eq!(blocker.code, "stub_manifest_unreconciled");
    assert!(blocker.detail.contains("1 stub(s)"), "{}", blocker.detail);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn a_page_names_the_pr_only_at_a_word_start_with_the_number() {
    assert!(page_names_pr("May PR 3036 merge?", 3036));
    assert!(page_names_pr("pr-3036 ships the splash", 3036));
    assert!(page_names_pr("(PR #3036)", 3036));
    assert!(!page_names_pr("PRs 3036 land", 3036));
    assert!(!page_names_pr("the PR is 3036", 3036));
    assert!(!page_names_pr("PR 30365", 3036));
    assert!(!page_names_pr("plain 3036", 3036));
}

#[test]
fn an_approval_names_a_head_by_any_unique_hex_prefix_of_seven_or_more() {
    let head = "52caec1527aabbccddeeff00112233445566778";
    assert!(text_names_head("Approve PR 4444 at 52caec1527", head));
    assert!(text_names_head("at 52CAEC1 please", head));
    assert!(text_names_head(&format!("full {head}"), head));
    assert!(!text_names_head("at 52caec", head), "six is too short");
    assert!(!text_names_head("at 52caec9", head), "a diverging prefix");
    assert!(!text_names_head("", ""));
}

#[test]
fn a_decline_after_the_approved_commit_voids_the_carry() {
    let head = "0123456789abcdef0123456789abcdef01234567";
    let look = "May PR 9 merge as painted? (node at 01234567)\nHold for changes";
    assert!(visual_decline_at_head(look, 9, head));
    assert!(!visual_decline_at_head(
        look,
        9,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    ));
    assert!(!visual_decline_at_head(look, 8, head));
    for (question, expected) in [
        ("visual approval PR 9 at 01234567", true),
        ("Approve the look of PR 9 at 01234567?", true),
        ("May PR 9 merge at 01234567?", true),
        ("Can PR 9 merge at 01234567?", true),
        ("May PR 9 change its merge-base at 01234567?", false),
        (
            "How does PR 9 configure visual approval at 01234567?",
            false,
        ),
        ("How does PR 9 configure routing at 01234567?", false),
    ] {
        let text = format!("{question}\nHold for changes");
        assert_eq!(visual_decline_at_head(&text, 9, head), expected, "{text}");
    }
    let question = look.lines().next().unwrap();
    let page = |answer| {
        format!("---\nquestion_id: q-1\nstatus: answered\nask: {question}\nanswer: {answer}\n---\n")
    };
    for (answer, expected) in [
        ("Hold for changes", true),
        ("b", true),
        ("2. Hold for changes", true),
        ("No, change the border", true),
        ("not sure", false),
        ("Resolved by the team", false),
    ] {
        assert_eq!(
            visual_decline_at_head(&page(answer), 9, head),
            expected,
            "{answer}"
        );
    }
    assert!(!visual_decline_at_head(question, 9, head));
    let declines = vec!["May PR 9 merge? answer 2 at c3".to_string()];
    assert!(declined_after(&declines, &["c3", "c4"]));
    let spelled = vec!["May PR 9 merge? answer 2 at 0123456789".to_string()];
    assert!(declined_after(
        &spelled,
        &["0123456789abcdef0123456789abcdef01234567"]
    ));
    assert!(!declined_after(&declines, &["c4"]));
    assert!(!declined_after(&[], &["c3"]));
    // A decline answered on another machine arrives as a board row, not a page.
    let board = |answer: &str| {
        json!({
            "trace": {"comms": "question", "recipient_kind": "user"},
            "question_id": "q-1",
            "question": "May PR 9 merge at 0123456789?",
            "decision": answer,
        })
    };
    let text = board_decline_text(&board("Hold for changes"), 9).unwrap();
    assert!(declined_after(
        &[text],
        &["0123456789abcdef0123456789abcdef01234567"]
    ));
    assert!(board_decline_text(&board("Approve"), 9).is_none());
    assert!(board_decline_text(&board("Hold for changes"), 8).is_none());
    // A reworded option label reads as an approval, so it never voids
    // the carry, and the gate reads the board answer it came from.
    assert!(answer_approves("Ship as painted"));
    assert!(board_decline_text(&board("Ship as painted"), 9).is_none());
}

/// The specimen behind the scoping rule: the run store is global and fnh
/// PR 70 exists, so a fno-web checkout asking about its own PR 70 saw
/// fnh's plan answer and the fidelity gate refused the wrong PR. A row
/// whose pr_url names another repo never answers; a slug-matching row or
/// a row with no pr_url still does.
#[test]
fn a_foreign_repos_pr_url_never_answers_a_shared_pr_number() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // Saved-env guard: other tests read these pins, so restore, not remove.
    // Claiming hermetic manufactures the fence's claim, so every root the
    // fence judges must be pinned under std::env::temp_dir() here: the CI
    // cargo job exports FNO_AGENT_HOME=$RUNNER_TEMP/fno-agent for the
    // whole job, and an unpinned claim made the fence refuse that ambient
    // value (the cli-ci red this test shipped).
    struct Pins {
        hermetic: Option<std::ffi::OsString>,
        state: Option<std::ffi::OsString>,
        agents_home: Option<std::ffi::OsString>,
        spaces: Option<std::ffi::OsString>,
        fno_home: Option<std::ffi::OsString>,
    }
    impl Drop for Pins {
        fn drop(&mut self) {
            match &self.hermetic {
                Some(v) => std::env::set_var("FNO_TEST_HERMETIC", v),
                None => std::env::remove_var("FNO_TEST_HERMETIC"),
            }
            match &self.state {
                Some(v) => std::env::set_var("FNO_STATE_DIR", v),
                None => std::env::remove_var("FNO_STATE_DIR"),
            }
            match &self.agents_home {
                Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
                None => std::env::remove_var("FNO_AGENT_HOME"),
            }
            match &self.spaces {
                Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
                None => std::env::remove_var("FNO_SPACES_DIR"),
            }
            match &self.fno_home {
                Some(v) => std::env::set_var("FNO_HOME", v),
                None => std::env::remove_var("FNO_HOME"),
            }
        }
    }
    let _pins = Pins {
        hermetic: std::env::var_os("FNO_TEST_HERMETIC"),
        state: std::env::var_os("FNO_STATE_DIR"),
        agents_home: std::env::var_os("FNO_AGENT_HOME"),
        spaces: std::env::var_os("FNO_SPACES_DIR"),
        fno_home: std::env::var_os("FNO_HOME"),
    };
    std::env::set_var("FNO_TEST_HERMETIC", "1");
    let state = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_STATE_DIR", state.path());
    std::env::set_var("FNO_AGENT_HOME", state.path().join("agents-home"));
    std::env::set_var("FNO_SPACES_DIR", state.path().join("spaces"));
    std::env::set_var("FNO_HOME", state.path().join("fno-home"));

    // The checkout: fno-web origin, so the slug is fnodotdev/fno-web.
    let repo = tempfile::tempdir().unwrap();
    for args in [
        ["init", "-q"].as_slice(),
        [
            "config",
            "remote.origin.url",
            "git@github.com:fnodotdev/fno-web.git",
        ]
        .as_slice(),
    ] {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    // The store keeps each run's newest row, so the checkout's own run
    // (one session id) is re-recorded per case instead of rewritten.
    let record = |cwd: &Path, run: serde_json::Value| {
        crate::loopcheck::seed_run_rows(&crate::paths_cli::global_events_json(cwd), &[run]);
    };
    let fnh_row = json!({
        "session_id": "fnh-run",
        "pr_number": 70,
        "pr_url": "https://github.com/fnodotdev/fnh/pull/70",
        "plan_path": "/fnh/plan.md",
    });

    // The specimen: only the other repo's row exists. It names another
    // repo, so it never answers and the gate stays silent.
    record(repo.path(), fnh_row.clone());
    assert_eq!(run_plan_path(repo.path(), 70), None);

    // An unresolvable origin cannot prove any pr_url is ours, so a row
    // that carries one stays silent there too.
    let bare = tempfile::tempdir().unwrap();
    record(bare.path(), fnh_row);
    assert_eq!(run_plan_path(bare.path(), 70), None);

    // A row with no pr_url may answer: unmarked provenance keeps the old
    // first-match fail-open shape.
    record(
        repo.path(),
        json!({"session_id": "web-run", "pr_number": 70, "plan_path": "/web/plan.md"}),
    );
    assert_eq!(
        run_plan_path(repo.path(), 70).as_deref(),
        Some("/web/plan.md")
    );

    // The slug match outranks the rest, whatever order the rows hold.
    record(
        repo.path(),
        json!({
            "session_id": "web-run",
            "pr_number": 70,
            "pr_url": "https://github.com/fnodotdev/fno-web/pull/70",
            "plan_path": "/web/chosen.md",
        }),
    );
    assert_eq!(
        run_plan_path(repo.path(), 70).as_deref(),
        Some("/web/chosen.md")
    );

    // A prefix-sibling repo's url contains this slug as a substring but
    // names a different path segment; it never reads as a match.
    let sibling = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(sibling.path())
        .status()
        .expect("git runs");
    assert!(status.success(), "git init failed");
    let status = std::process::Command::new("git")
        .args([
            "config",
            "remote.origin.url",
            "git@github.com:fnodotdev/fno.git",
        ])
        .current_dir(sibling.path())
        .status()
        .expect("git runs");
    assert!(status.success(), "git config failed");
    record(
        sibling.path(),
        json!({
            "session_id": "web-run",
            "pr_number": 70,
            "pr_url": "https://github.com/fnodotdev/fno-web/pull/70",
            "plan_path": "/web/plan.md",
        }),
    );
    assert_eq!(run_plan_path(sibling.path(), 70), None);
}
#[test]
fn the_carry_maps_absent_declined_clear_ask_and_warn_over_the_paint_diff() {
    // The verdict mapping itself, over facts the fakes serve: no look
    // record anywhere is Absent; a decline after the approved commit is
    // Declined; a compare naming no paint file Clear; paint hunks Ask
    // with the payload naming what moved; an unreadable compare Warn.
    struct RouteFake(Vec<(String, String)>, Option<String>);
    impl GateReads for RouteFake {
        fn gh_read(&self, _cwd: &Path, args: &[String]) -> Result<(bool, String), String> {
            let joined = args.join(" ");
            for (needle, out) in &self.0 {
                if joined.contains(needle.as_str()) {
                    return Ok((true, out.clone()));
                }
            }
            Err("no route".to_string())
        }
        fn fno_read(
            &self,
            _cwd: &Path,
            _args: &[String],
        ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
            self.1
                .clone()
                .map(|text| (Some(0), text.into_bytes(), Vec::new()))
                .ok_or_else(|| "no fno config accounts route".to_string())
        }
    }
    let tmp = std::env::temp_dir().join(format!("xc-map-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join(".fno")).unwrap();
    let spaces = std::env::temp_dir().join(format!("xc-map-spaces-{}", std::process::id()));
    std::fs::create_dir_all(&spaces).unwrap();
    let _env_lock = crate::pr_status::cache_env_lock();
    crate::paths::pin_test_claims_root(&spaces);
    // A guard, not a manual restore: a mid-test assert must not leak the
    // pinned env into the tests that follow in this process.
    struct RestoreEnv(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var("FNO_SPACES_DIR", v),
                None => std::env::remove_var("FNO_SPACES_DIR"),
            }
            match self.1.take() {
                Some(v) => std::env::set_var("FNO_HOME", v),
                None => std::env::remove_var("FNO_HOME"),
            }
        }
    }
    let _env = RestoreEnv(
        std::env::var_os("FNO_SPACES_DIR"),
        std::env::var_os("FNO_HOME"),
    );
    std::env::set_var("FNO_SPACES_DIR", &spaces);
    std::env::set_var("FNO_HOME", &tmp);
    std::fs::write(
        tmp.join(".fno/config.toml"),
        "merge.visual_paint_paths = [\"crates/fno/src/ui/client/**\"]\n",
    )
    .unwrap();
    let qdir = crate::escalation::questions_dir(&tmp);
    std::fs::create_dir_all(&qdir).unwrap();
    let head = "a".repeat(40);
    let pushed = "b".repeat(40);
    let node = "x-carrymap";
    let paint = vec!["crates/fno/src/ui/client/**".to_string()];
    let page = |answer: &str, body: &str| {
        format!(
            "---\nquestion_id: q-map\nstatus: answered\ntitle: May PR 9 merge?\n\
                 answer: {answer}\n---\n{body}\n"
        )
    };
    let approve = page("1. Merge as painted", &format!("PR 9 at head {head}"));
    let hold = page(
        "2. Hold for changes",
        &format!("PR 9 at {}", pushed.get(..10).unwrap_or(&pushed)),
    );
    // The compare read between the approved commit and the pushed head;
    // each case serves its own body, and Warn serves no compare route.
    let routes = |compare: &str| -> Vec<(String, String)> {
        vec![
            ("/commits".to_string(), format!("{head}\n{pushed}\n")),
            (format!("compare/{head}...{pushed}"), compare.to_string()),
        ]
    };
    // Absent: no page anywhere, whatever the compare answers.
    let fake = RouteFake(routes(""), None);
    assert!(matches!(
        approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint),
        Carry::Absent
    ));
    // Declined: an approve at head, then a hold naming the pushed commit.
    std::fs::write(qdir.join("q-map-approve.md"), &approve).unwrap();
    std::fs::write(qdir.join("q-map-hold.md"), &hold).unwrap();
    assert!(matches!(
        approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint),
        Carry::Declined(_)
    ));
    std::fs::remove_file(qdir.join("q-map-hold.md")).unwrap();
    // Clear: files moved since the approved commit, none on the paint
    // surface, so the look stands.
    std::fs::write(qdir.join("q-map-approve.md"), &approve).unwrap();
    let fake = RouteFake(routes("PAINTFILE README.md\n@@ -1,2 +1,3 @@\n"), None);
    assert!(matches!(
        approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint),
        Carry::Clear
    ));
    // Ask: paint moved, and the payload names the approved commit and
    // the hunk that moved, so the re-ask page can list it.
    let fake = RouteFake(
        routes("PAINTFILE crates/fno/src/ui/client/theme.rs\n@@ -10,7 +10,9 @@ fn theme()\n"),
        None,
    );
    let Carry::Ask(ask) = approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint) else {
        panic!("paint moved since the approval, so the carry asks");
    };
    assert_eq!(ask.approved, head);
    let [hunk] = ask.hunks.as_slice() else {
        panic!("one paint file moved, so the payload names one hunk");
    };
    assert_eq!(hunk.file, "crates/fno/src/ui/client/theme.rs");
    assert_eq!(hunk.headers, vec!["@@ -10,7 +10,9 @@ fn theme()"]);
    for (subject, authority, lifecycle, from, expected) in [
        (node, "role", "live", head.as_str(), true),
        ("other", "role", "live", head.as_str(), false),
        (node, "operator", "live", head.as_str(), false),
        (node, "role", "superseded", head.as_str(), false),
        (node, "role", "live", pushed.as_str(), false),
    ] {
        let ruling = json!({"decisions": [{
            "subject": subject, "authority_source": authority, "lifecycle": lifecycle,
            "decision": format!("Carry visual approval: PR 9 from {from} to {pushed}"),
            "rationale": "Checked diff: input handling only; rendered output unchanged"
        }]})
        .to_string();
        let fake = RouteFake(
            routes("PAINTFILE crates/fno/src/ui/client/theme.rs"),
            Some(ruling),
        );
        assert_eq!(
            matches!(
                approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint),
                Carry::Clear
            ),
            expected
        );
    }
    // Warn: the compare read fails, and the carry warns instead of
    // holding.
    let fake = RouteFake(
        vec![("/commits".to_string(), format!("{head}\n{pushed}\n"))],
        None,
    );
    assert!(matches!(
        approval_carries(&fake, &tmp, 9, &pushed, Some(node), &paint),
        Carry::Warn(_)
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&spaces);
}

fn entry_note(ts: &str, text: &str) -> Value {
    json!({"ts": ts, "text": text, "source_session_id": "a660d4ed-1234"})
}

#[test]
fn a_visual_log_entry_holds_until_an_approve_at_its_head() {
    let posted = entry_note(
        "2026-11-25T18:00:00Z",
        "Visual Log entry: PR 627 head 0123456789abcdef on AFYNBL89Kn by lara",
    );
    let change = entry_note(
        "2026-11-25T18:30:00Z",
        "Visual Log: Change at PR 627 head 0123456789. Too dim.",
    );
    let open = open_entries(&[posted.clone(), change.clone()], 627);
    assert_eq!(
        open,
        vec![OpenEntry {
            page: "AFYNBL89Kn".into(),
            head: "0123456789abcdef".into(),
            lead: "lara".into(),
            at: "2026-11-25T18:00:00Z".into(),
        }]
    );
    let node = json!({"progress_notes": [posted, change]});
    let hold = open_entry_hold(Some(&node), 627, &["a.rs"]).expect("an open entry holds");
    assert_eq!(hold.code, "visual_look_pending");
    assert!(visual_holds_merge(&hold.code));
    assert!(
        hold.detail.contains("AFYNBL89Kn") && hold.detail.contains("ask lara"),
        "{}",
        hold.detail
    );
    // Another PR's entry, or an approve at another head, leaves it open.
    assert!(open_entries(&[posted.clone()], 62).is_empty());
    let other_head = entry_note(
        "2026-11-25T19:00:00Z",
        "Visual Log: Approve at PR 627 head fedcba9876. ",
    );
    assert_eq!(open_entries(&[posted.clone(), other_head], 627).len(), 1);
    // An approve at the entry's head closes it; one written before it does not.
    let approve = |ts| entry_note(ts, "Visual Log: Approve at PR 627 head 0123456789. ");
    let after = approve("2026-11-25T19:00:00Z");
    assert!(open_entries(&[posted.clone(), after], 627).is_empty());
    let before = approve("2026-11-25T17:00:00Z");
    assert_eq!(open_entries(&[before, posted], 627).len(), 1);
    // Only the newest entry on a page holds.
    let old = entry_note(
        "2026-11-25T18:00:00Z",
        "Visual Log entry: PR 627 head 0123456789abcdef on pageA",
    );
    let new = entry_note(
        "2026-11-25T20:00:00Z",
        "Visual Log entry: PR 627 head 1111111111aaaa on pageA",
    );
    let approve_new = entry_note(
        "2026-11-25T21:00:00Z",
        "Board verdict: Approve at PR 627 head 1111111111 on pageA.",
    );
    assert!(open_entries(&[old.clone(), new.clone(), approve_new], 627).is_empty());
    // No `by` names the lead: the posting session stands in.
    let open = open_entries(&[old, new], 627);
    let [newest] = open.as_slice() else {
        panic!("one page holds one entry: {open:?}");
    };
    assert_eq!(newest.head, "1111111111aaaa");
    assert_eq!(newest.lead, "the lead that posted it (session a660d4ed)");
    // The reader's backstop note names the epic's lead in several words.
    let backstop = entry_note(
        "2026-11-25T20:00:00Z",
        "Visual Log entry: PR 627 head 1111111111aaaa on pageB by the lead of x-5bd0.",
    );
    let leads: Vec<String> = open_entries(&[backstop], 627)
        .into_iter()
        .map(|e| e.lead)
        .collect();
    assert_eq!(leads, ["the lead of x-5bd0"]);
    // A node with no notes, or no node bound, holds nothing.
    assert!(open_entry_hold(Some(&json!({})), 627, &["a.rs"]).is_none());
    assert!(open_entry_hold(None, 627, &["a.rs"]).is_none());
}

#[test]
fn role_approvals_read_through_the_real_decision_lane_map() {
    // Serves the rows of one lane exactly as the decisions door does: the
    // row's own `decision_lane` must equal the `--lane` the gate asked for.
    struct LaneFake(Vec<Value>);
    impl GateReads for LaneFake {
        fn gh_read(&self, _cwd: &Path, _args: &[String]) -> Result<(bool, String), String> {
            Err("no gh".to_string())
        }
        fn fno_read(
            &self,
            _cwd: &Path,
            args: &[String],
        ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
            let lane = args
                .iter()
                .position(|a| a == "--lane")
                .and_then(|i| args.get(i + 1))
                .ok_or("no --lane")?;
            let rows: Vec<&Value> = self
                .0
                .iter()
                .filter(|r| crate::decision_index::decision_lane(r) == lane.as_str())
                .collect();
            let body = json!({"decisions": rows}).to_string();
            Ok((Some(0), body.into_bytes(), Vec::new()))
        }
    }
    let head = "a".repeat(40);
    let pushed = "b".repeat(40);
    let row = |authority: &str, head: &str, rationale: &str| {
        json!({
            "subject": "x-look", "authority_source": authority, "lifecycle": "live",
            "decision": format!("Approved: PR 535 at {head} as built"),
            "rationale": rationale,
        })
    };
    let tmp = std::env::temp_dir().join(format!("xc-lane-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let clears = |rows: Vec<Value>, head: &str| {
        let fake = LaneFake(rows);
        role_chat_clears_pr(&fake, &tmp, 535, head, "x-look")
    };
    let chat = "user in chat: approved the look";
    assert!(clears(vec![row("role", &head, chat)], &head));
    assert!(!clears(vec![row("role", &head, chat)], &pushed));
    assert!(!clears(vec![row("role", &head, "no attestation")], &head));
    // An agent-authority row lands in the same lane and never clears.
    assert!(!clears(vec![row("agent", &head, chat)], &head));
    let _ = std::fs::remove_dir_all(&tmp);
}
