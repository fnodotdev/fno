use super::*;

fn temp_cache_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-pr-status-cache-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A row as the writer mints it, freeze-store stamp included: the serve
/// guards refuse a row that predates the stamp.
fn seed_row(dir: &Path, name: &str, head: &str) {
    let mut row = json!({
        "checkout_repo": git_slug(dir).unwrap_or_default(),
        "ts": now_secs(),
        "exit": 0,
        "architect": {"repo":"canonical/repo", "material": crate::merge_architect::cache_material(dir, "canonical/repo", 42, head)},
        "output": {"head": head, "verdict": "green", "settled": true, "green": true,
            "evals_gate": {"state":"FAILURE", "description":"old gate evidence"},
            "merge_decision": {"outcome":"authorized", "warnings":[{"code":"docs_line_missing", "detail":"doc evidence"}]}},
    });
    row.as_object_mut().unwrap().insert(
        "freeze_store".into(),
        json!(crate::pr_status_facts::freeze_store_word()),
    );
    write_row(dir, name, &row);
}

/// A miss lock held elsewhere answers a wait, never a panic: with no row
/// a bare unknown, with a row that row degraded. Both are unsettled.
#[test]
fn a_held_miss_lock_answers_unsettled_instead_of_panicking() {
    let dir = temp_cache_dir("contended");
    let key = "Owner--Repo-42-aaaaaaaa1111";
    let _held = crate::gh_budget::FileLock::try_acquire(&dir.join(format!("{key}.lock")))
        .expect("the test holds the lock");

    let (code, stdout, _) = miss_lock(&dir, key, "Owner--Repo", 42, false, Some(1))
        .expect_err("a held lock answers instead of locking");
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("status_lock_busy"), "{stdout}");

    assert!(
        matches!(
            miss_lock(&dir, key, "Owner--Repo", 42, true, Some(1))
                .expect("a refresh caller is never answered with the wait row"),
            MissLock::RefreshUnlocked
        ),
        "a refresh caller proceeds to its own live read without the lock"
    );

    assert_eq!(busy_tries(&dir, "Owner--Repo", 42, false), None);
    seed_row(&dir, key, "aaaaaaaa1111");
    assert_eq!(
        busy_tries(&dir, "Owner--Repo", 42, false),
        Some(1),
        "a cached row answers a busy lock at once"
    );
    assert_eq!(busy_tries(&dir, "Owner--Repo", 42, true), None);
    let (code, stdout, stderr) = miss_lock(&dir, key, "Owner--Repo", 42, false, Some(1))
        .expect_err("a held lock answers instead of locking");
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("\"stale_verdict\":\"green\""), "{stdout}");
    assert!(!stdout.contains("doc evidence"), "{stdout}");
    assert!(!stderr.contains("docs_line_missing"), "{stderr}");
    assert!(!stderr.contains("evals gate red"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unopenable_cache_lock_allows_a_live_read() {
    let dir = temp_cache_dir("unopenable");
    let key = "Owner--Repo-42-aaaaaaaa1111";
    std::fs::create_dir(dir.join(format!("{key}.lock"))).unwrap();
    assert!(matches!(
        miss_lock(&dir, key, "Owner--Repo", 42, false, Some(1))
            .expect("an inaccessible lock must not turn a live read into unknown"),
        MissLock::Unavailable
    ));
    let _ = std::fs::remove_dir_all(dir);
}

/// The zero-network tick's serve: a young row minted FOR the required
/// head answers; the mismatch case is pinned by the head-guard test
/// above. No probe is involved, so 0 gh calls is inherent.
#[test]
fn a_young_row_minted_for_the_head_serves_fresh_tick() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let ambient = std::env::temp_dir()
        .parent()
        .unwrap()
        .join("fno-ci-ambient");
    let _ambient = [
        crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", ambient.to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", ambient.to_str().unwrap()),
    ];
    let _root = crate::paths::DeclaredRoot::declare_held("pr-cache-architect");
    let dir = temp_cache_dir("freshtick");
    let config = dir.join("config.toml");
    std::fs::write(&config, "").unwrap();
    let _pins = [
        crate::claims::EnvVarGuard::set("FNO_CONFIG", config.to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_TEST_HERMETIC", "1"),
        crate::claims::EnvVarGuard::set("FNO_HOME", dir.join("home").to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.join("home").to_str().unwrap()),
        crate::claims::EnvVarGuard::set(
            "FNO_GRAPH_JSON",
            dir.join("home/db/graph.db").to_str().unwrap(),
        ),
        crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", dir.join("spaces").to_str().unwrap()),
    ];
    seed_row(&dir, "Owner--Repo-42-aaaaaaaa1111", "aaaaaaaa1111");
    let (code, stdout, stderr) = fresh_serve(
        &CaseProbe::zero_call("zero-network serve"),
        &dir,
        &dir,
        "Owner/Repo",
        "Owner--Repo",
        "42",
        now_secs(),
        Some("aaaaaaaa1111"),
    )
    .expect("a young matching row serves");
    assert_eq!(code, 0);
    assert!(stdout.contains("\"head\":\"aaaaaaaa1111\""), "{stdout}");
    assert!(stdout.contains("\"cached\":true"), "{stdout}");
    assert!(
        stderr.contains("warn: docs_line_missing: doc evidence"),
        "{stderr}"
    );
    assert!(stderr.contains("evals gate red"), "{stderr}");
    let facts = crate::authorized_merge::PrFacts {
        number: 42,
        head_sha: "aaaaaaaa1111".into(),
        url: "https://github.com/canonical/repo/pull/42".into(),
        ..Default::default()
    };
    let produced = crate::merge_architect::evidence(
        &crate::authorized_merge::RealProbes,
        &dir,
        &facts,
        true,
        &[],
    )
    .expect("unavailable inputs publish an advisory record");
    assert_eq!(produced.code, "architect_unavailable");
    assert!(
        fresh_serve(
            &CaseProbe::zero_call("zero-network serve"),
            &dir,
            &dir,
            "Owner/Repo",
            "Owner--Repo",
            "42",
            now_secs(),
            Some("aaaaaaaa1111"),
        )
        .is_none(),
        "an architect attempt invalidates a young row even through an old repository name"
    );
    let mut row: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("Owner--Repo-42-aaaaaaaa1111.json")).unwrap(),
    )
    .unwrap();
    row.as_object_mut()
        .unwrap()
        .insert("head_unverified".into(), json!(true));
    let (_, stdout, stderr) = serve(&row, false).unwrap();
    assert!(stdout.contains("status_stale"), "{stdout}");
    assert!(!stdout.contains("doc evidence"), "{stdout}");
    assert!(!stderr.contains("docs_line_missing"), "{stderr}");
    assert!(!stderr.contains("evals gate red"), "{stderr}");
    // The outage-refusal arm's contract: without `--refresh` a newest row
    // answers degraded; with `--refresh` no row ever answers, so the
    // caller falls through to the live read. Measured live: `--refresh`
    // served the stale row (`status_stale`, `stale_serve`) while a green
    // head waited on GitHub, and the merge gate blocked on the fake
    // unknown.
    let outage_row = json!({
        "checkout_repo": "",
        "ts": now_secs(),
        "exit": 0,
        "output": {"verdict": "green", "green": true, "settled": true},
    });
    let (code, stdout, _) =
        outage_serve(false, Some(outage_row.clone())).expect("the ride-out serve answers");
    assert_eq!(code, 3);
    assert!(stdout.contains("status_stale"), "{stdout}");
    assert!(
        outage_serve(true, Some(outage_row)).is_none(),
        "--refresh must fall through to the live read, never the stale row"
    );
    assert!(outage_serve(false, None).is_none(), "no row, no serve");
    // The failed-freeze arms: a row whose freeze read failed is stamped at
    // write and answers only a caller whose own freeze read fails the same
    // way. Old code served it to everyone: only freeze_store_ok gated a
    // fresh serve, and the stamp carries the current word.
    let _ = std::fs::remove_file(dir.join("Owner--Repo-42-aaaaaaaa1111.json"));
    let agent_home = dir.join("agent-home");
    std::fs::create_dir_all(&agent_home).unwrap();
    let _home = crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", agent_home.to_str().unwrap());
    let held_out = json!({"head": "bbbbbbbb2222", "verdict": "green", "settled": true,
        "evals_gate": {"state":"FAILURE", "description":"old gate evidence"},
        "merge_decision": {"outcome":"blocked",
            "blockers":[{"code":"merge_freeze","class":"held",
                "detail":"merge_freeze: a merge freeze holds"}]}});
    assert!(
        !payload_freeze_read_failed(&held_out),
        "a declared freeze is the store's truth and stamps no failure"
    );
    let unreadable_out = json!({"head": "bbbbbbbb2222", "verdict": "green", "settled": true,
        "evals_gate": {"state":"FAILURE", "description":"old gate evidence"},
        "merge_decision": {"outcome":"blocked",
            "blockers":[{"code":"merge_freeze_unreadable","class":"unknown",
                "detail":"merge_freeze: the freeze is unreadable (read the merge_freeze row on the store: no route); the merge fails closed"}]}});
    assert!(
        payload_freeze_read_failed(&unreadable_out),
        "the unreadable blocker stamps the row"
    );
    let mut marked = json!({
        "checkout_repo": git_slug(&dir).unwrap_or_default(),
        "ts": now_secs(),
        "exit": 0,
        "architect": {"repo":"canonical/repo", "material": crate::merge_architect::cache_material(&dir, "canonical/repo", 42, "bbbbbbbb2222")},
        "output": unreadable_out,
    });
    let obj = marked.as_object_mut().unwrap();
    obj.insert(
        "freeze_store".into(),
        json!(crate::pr_status_facts::freeze_store_word()),
    );
    obj.insert("freeze_read_failed".into(), json!(true));
    write_row(&dir, "Owner--Repo-42-bbbbbbbb2222", &marked);
    assert!(
        fresh_serve(
            &CaseProbe::zero_call("marked row refused to a working store"),
            &dir,
            &dir,
            "Owner/Repo",
            "Owner--Repo",
            "42",
            now_secs(),
            Some("bbbbbbbb2222"),
        )
        .is_none(),
        "a failed-freeze row does not answer a caller whose own freeze read answers"
    );
    std::fs::write(agent_home.join("merge-freeze.json"), "{corrupt").unwrap();
    let (code, stdout, _) = fresh_serve(
        &CaseProbe::zero_call("marked row serves a failing store"),
        &dir,
        &dir,
        "Owner/Repo",
        "Owner--Repo",
        "42",
        now_secs(),
        Some("bbbbbbbb2222"),
    )
    .expect("the caller's own freeze read fails the same way, so the row answers");
    assert_eq!(code, 0);
    assert!(stdout.contains("\"cached\":true"), "{stdout}");
    assert!(stdout.contains("merge_freeze_unreadable"), "{stdout}");
    assert!(stdout.contains("the freeze is unreadable"), "{stdout}");
    // The second unavailable cause: the record reads and the decision
    // store does not answer. The gate asks the same verdict the merge
    // owner's probe asks, so this caller serves the marked row too. The
    // old gate asked only the record read, which answers here, so the row
    // refused and every status read went live to GitHub until the store
    // returned. A fresh state root fails the store read: neither of its
    // legs exists, and a store with neither leg is unreadable.
    let broken_state = dir.join("broken-state");
    std::fs::create_dir_all(&broken_state).unwrap();
    let _broken = [
        crate::claims::EnvVarGuard::set("FNO_STATE_DIR", broken_state.to_str().unwrap()),
        crate::claims::EnvVarGuard::set("FNO_HOME", broken_state.to_str().unwrap()),
    ];
    std::fs::write(
        agent_home.join("merge-freeze.json"),
        r#"{"version":1,"subject":"old","set_by":"t","allow":[]}"#,
    )
    .unwrap();
    let mut marked2 = marked.clone();
    let obj2 = marked2.as_object_mut().unwrap();
    let arch = obj2
        .get_mut("architect")
        .and_then(|v| v.as_object_mut())
        .unwrap();
    arch.insert(
        "material".into(),
        json!(crate::merge_architect::cache_material(
            &dir,
            "canonical/repo",
            42,
            "bbbbbbbb2222"
        )),
    );
    write_row(&dir, "Owner--Repo-42-bbbbbbbb2222", &marked2);
    let (code2, stdout2, _) = fresh_serve(
        &CaseProbe::zero_call("marked row serves an unreadable decision store"),
        &dir,
        &dir,
        "Owner/Repo",
        "Owner--Repo",
        "42",
        now_secs(),
        Some("bbbbbbbb2222"),
    )
    .expect("the caller's own fold is unavailable the same way, so the row answers");
    assert_eq!(code2, 0);
    assert!(stdout2.contains("\"cached\":true"), "{stdout2}");
    assert!(stdout2.contains("merge_freeze_unreadable"), "{stdout2}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bare_read_in_a_checkout_with_no_pr_refuses_naming_the_number() {
    // The bare spelling (pr 0) resolves the branch's PR; in a directory
    // with no repo and no PR, the read refuses with the explicit spelling
    // instead of querying PR 0 and answering a 404 costume.
    let dir = temp_cache_dir("bare-refusal");
    let payload = json!({"cwd": dir.to_string_lossy(), "pr": 0});
    let (code, stdout, stderr) = status_read(&payload);
    assert_eq!(code, 4);
    assert!(stdout.contains("\"verdict\":\"error\""), "{stdout}");
    assert!(stdout.contains("fno do pr status <number>"), "{stdout}");
    assert!(stderr.contains("fno do pr status <number>"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read past its deadline answers a named wait, never a verdict.
#[test]
fn a_slow_read_answers_status_slow_unsettled() {
    let dir = temp_cache_dir("slow");
    let (code, stdout, stderr) = unknown_serve(
        &dir,
        "",
        "Owner--Repo",
        42,
        "status_slow",
        "the live read passed 10s",
    );
    assert_eq!(code, 3);
    assert!(stdout.contains("\"settled\":false"), "{stdout}");
    assert!(stdout.contains("status_slow"), "{stdout}");
    assert!(stderr.contains("passed 10s"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The serve-side probe: counts its calls, can answer the runs-listing
/// read with a body, can fail the transport, and can panic on any call
/// (the zero-network arms' proof). `case` names the test case in the panic.
struct CaseProbe {
    case: &'static str,
    body: String,
    fails: bool,
    panic_on_call: bool,
    calls: std::cell::Cell<usize>,
}
impl CaseProbe {
    fn zero_call(case: &'static str) -> Self {
        Self {
            case,
            body: String::new(),
            fails: false,
            panic_on_call: true,
            calls: std::cell::Cell::new(0),
        }
    }
    fn serving(body: String) -> Self {
        Self {
            case: "serving",
            body,
            fails: false,
            panic_on_call: false,
            calls: std::cell::Cell::new(0),
        }
    }
    fn failing() -> Self {
        Self {
            case: "failing",
            body: String::new(),
            fails: true,
            panic_on_call: false,
            calls: std::cell::Cell::new(0),
        }
    }
}
impl GhProbe for CaseProbe {
    fn run_gh(&self, _cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        self.calls.set(self.calls.get() + 1);
        if self.panic_on_call {
            panic!("serve case `{}` spent a gh call: {args:?}", self.case);
        }
        if self.fails {
            return Err("listing refused".to_string());
        }
        Ok((true, self.body.clone(), String::new()))
    }
}

/// A settled green row for `head`, carrying `fingerprint` (null omits the
/// field: the legacy-row arm) and the freeze-store stamp the writer mints.
fn settled_row_json(head: &str, fingerprint: &Value) -> Value {
    let mut output = json!({
        "head": head,
        "verdict": "green",
        "settled": true,
        "green": true,
    });
    if !fingerprint.is_null() {
        output
            .as_object_mut()
            .unwrap()
            .insert("runs_fingerprint".into(), fingerprint.clone());
    }
    let mut row = json!({"checkout_repo": "", "ts": now_secs(), "exit": 0, "output": output});
    row.as_object_mut().unwrap().insert(
        "freeze_store".into(),
        json!(crate::pr_status_facts::freeze_store_word()),
    );
    row
}

/// A pending row for `head`: the fingerprint rides along even though the
/// plateau guard never fires for this shape. Stamped like the writer mints.
fn pending_row_json(head: &str, fingerprint: &Value) -> Value {
    let mut row = json!({
        "checkout_repo": "",
        "ts": now_secs(),
        "exit": 3,
        "output": {
            "head": head,
            "verdict": "pending",
            "settled": false,
            "green": false,
            "runs_fingerprint": fingerprint,
        },
    });
    row.as_object_mut().unwrap().insert(
        "freeze_store".into(),
        json!(crate::pr_status_facts::freeze_store_word()),
    );
    row
}

/// The fingerprint contract table. The G3 scope caps new test declarations
/// in pr_status paths, so the parse rows, the match matrix and every serve
/// arm ride ONE declaration; each case names itself in its assertion. The
/// PR 799 specimen anchors the serve rows: the guards re-fired at the same
/// head while the row still recorded the pre-refire run, and the serve must
/// bust to the live path for exactly the one validation read.
#[test]
fn the_fingerprint_table_busts_a_refire_and_serves_the_plateau() {
    let key = "Owner--Repo-42-aaaaaaaa1111";
    let head = "aaaaaaaa1111";
    let recorded = RunsFingerprint {
        run_id: 100,
        run_started_at: Some("2026-12-01T10:00:00Z".into()),
    };

    // What a projection records: the newest run id wins, the clock rides
    // when the source carries it, the rollup's Actions links are the
    // fallback, and no run identity at all records none.
    let parse_cases: Vec<(&str, Value, Option<Value>, Option<RunsFingerprint>)> = vec![
        (
            "a listing body records the newest run and its clock",
            json!({
                "total_count": 2,
                "workflow_runs": [
                    {"id": 100, "run_started_at": "2026-12-01T10:00:00Z"},
                    {"id": 46622230142i64, "run_started_at": "2026-12-01T10:04:00Z"},
                ],
            }),
            None,
            Some(RunsFingerprint {
                run_id: 46622230142,
                run_started_at: Some("2026-12-01T10:04:00Z".into()),
            }),
        ),
        (
            "a bare run array records the same fingerprint",
            json!([
                {"id": 7, "run_started_at": "2026-12-01T09:00:00Z"},
                {"id": 9, "run_started_at": "2026-12-01T09:30:00Z"},
            ]),
            None,
            Some(RunsFingerprint {
                run_id: 9,
                run_started_at: Some("2026-12-01T09:30:00Z".into()),
            }),
        ),
        (
            "a re-run of an older run records its restarted clock",
            json!([
                {"id": 9, "run_started_at": "2026-12-01T09:00:00Z"},
                {"id": 7, "run_started_at": "2026-12-01T09:45:00Z"},
            ]),
            None,
            Some(RunsFingerprint {
                run_id: 9,
                run_started_at: Some("2026-12-01T09:45:00Z".into()),
            }),
        ),
        (
            "a rollup Actions link records the id without a clock",
            Value::Null,
            Some(json!([
                {"name": "docs", "targetUrl": "https://github.com/o/r/commit/ab12c3/checks"},
                {"name": "ci", "detailsUrl": "https://github.com/o/r/actions/runs/46622230142/job/99"},
                {"name": "ext", "detailsUrl": "https://ci.example.com/build/77"},
            ])),
            Some(RunsFingerprint {
                run_id: 46622230142,
                run_started_at: None,
            }),
        ),
        (
            "an empty listing with no rollup records none",
            json!({"total_count": 0, "workflow_runs": []}),
            None,
            None,
        ),
        (
            "no listing and an empty rollup record none",
            Value::Null,
            Some(json!([])),
            None,
        ),
    ];
    for (name, listing, rollup, want) in &parse_cases {
        let got =
            crate::gate::pr_status::runs_fingerprint::from_projection(listing, rollup.as_ref());
        assert_eq!(got.as_ref(), want.as_ref(), "parse case `{name}`");
    }

    // The match matrix: a re-fire busts on the id, a re-run busts on the
    // restarted clock at the same id, and a clockless record pairs with a
    // clocked one on the id alone.
    let match_cases: Vec<(&str, RunsFingerprint, RunsFingerprint, bool)> = vec![
        (
            "the same run and clock match",
            recorded.clone(),
            recorded.clone(),
            true,
        ),
        (
            "a re-fired id busts",
            recorded.clone(),
            RunsFingerprint {
                run_id: 46622230142,
                run_started_at: Some("2026-12-01T10:04:00Z".into()),
            },
            false,
        ),
        (
            "a restarted clock at the same id busts",
            recorded.clone(),
            RunsFingerprint {
                run_id: 100,
                run_started_at: Some("2026-12-01T10:30:00Z".into()),
            },
            false,
        ),
        (
            "a clockless record pairs with a clocked one on the id",
            RunsFingerprint {
                run_id: 100,
                run_started_at: None,
            },
            recorded.clone(),
            true,
        ),
        (
            "a clocked record pairs with a clockless one on the id",
            recorded.clone(),
            RunsFingerprint {
                run_id: 100,
                run_started_at: None,
            },
            true,
        ),
        (
            "a clockless id mismatch busts",
            RunsFingerprint {
                run_id: 100,
                run_started_at: None,
            },
            RunsFingerprint {
                run_id: 101,
                run_started_at: None,
            },
            false,
        ),
    ];
    for (name, row_recorded, live, want) in &match_cases {
        assert_eq!(row_recorded.matches(live), *want, "match case `{name}`");
    }

    // The serve arms: every bust spends exactly the one validation read and
    // falls to the live path; a matching fingerprint serves the plateau;
    // the legacy and pending rows keep zero network (any call panics,
    // naming its case).
    let fp = json!({"run_id": 100, "run_started_at": "2026-12-01T10:00:00Z"});
    struct ServeCase {
        name: &'static str,
        row: Value,
        probe: CaseProbe,
        want_code: Option<i32>,
        want_calls: usize,
        want_cached: bool,
    }
    let serve_cases = vec![
        ServeCase {
            name: "a re-fired newest run busts the settled serve",
            row: settled_row_json(head, &fp),
            probe: CaseProbe::serving(
                json!({
                    "workflow_runs": [
                        {"id": 100, "run_started_at": "2026-12-01T10:00:00Z"},
                        {"id": 46622230142i64, "run_started_at": "2026-12-01T10:04:00Z"},
                    ],
                })
                .to_string(),
            ),
            want_code: None,
            want_calls: 1,
            want_cached: false,
        },
        ServeCase {
            name: "a restarted clock at the same run id busts the serve",
            row: settled_row_json(head, &fp),
            probe: CaseProbe::serving(
                json!([{"id": 100, "run_started_at": "2026-12-01T10:30:00Z"}]).to_string(),
            ),
            want_code: None,
            want_calls: 1,
            want_cached: false,
        },
        ServeCase {
            name: "a matching fingerprint serves the plateau with one call",
            row: settled_row_json(head, &fp),
            probe: CaseProbe::serving(
                json!({
                    "workflow_runs": [
                        {"id": 99, "run_started_at": "2026-12-01T09:00:00Z"},
                        {"id": 100, "run_started_at": "2026-12-01T10:00:00Z"},
                    ],
                })
                .to_string(),
            ),
            want_code: Some(0),
            want_calls: 1,
            want_cached: true,
        },
        ServeCase {
            name: "a failed validation read busts the settled serve",
            row: settled_row_json(head, &fp),
            probe: CaseProbe::failing(),
            want_code: None,
            want_calls: 1,
            want_cached: false,
        },
        ServeCase {
            name: "a fingerprint-less row serves unvalidated with zero network",
            row: settled_row_json(head, &Value::Null),
            probe: CaseProbe::zero_call("legacy row"),
            want_code: Some(0),
            want_calls: 0,
            want_cached: true,
        },
        ServeCase {
            name: "a fingerprinted pending row serves without the fingerprint check",
            row: pending_row_json(head, &fp),
            probe: CaseProbe::zero_call("pending row"),
            want_code: Some(3),
            want_calls: 0,
            want_cached: true,
        },
    ];
    for (i, case) in serve_cases.into_iter().enumerate() {
        let dir = temp_cache_dir(&format!("table-{i}"));
        write_row(&dir, key, &case.row);
        let served = fresh_serve(
            &case.probe,
            &dir,
            &dir,
            "Owner/Repo",
            "Owner--Repo",
            "42",
            now_secs(),
            Some(head),
        );
        match (served, case.want_code) {
            (Some((code, stdout, _)), Some(want)) => {
                assert_eq!(code, want, "serve case `{}`", case.name);
                assert_eq!(
                    stdout.contains("\"cached\":true"),
                    case.want_cached,
                    "cached flag, serve case `{}`",
                    case.name
                );
            }
            (None, None) => {}
            (served, want) => panic!(
                "serve case `{}`: expected {want:?}, got {:?}",
                case.name, served
            ),
        }
        assert_eq!(
            case.probe.calls.get(),
            case.want_calls,
            "gh calls, serve case `{}`",
            case.name
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The freeze-store word closes the stale-blocker specimen on both arms: the key
/// material carries the word, so a row minted under one resolved store
/// misses the key-matched serves after `store.remote_url` changes, and the
/// pre-key serve refuses a row minted under another word or before rows
/// carried it. One declaration for the G3 cap; each arm names itself.
#[test]
fn the_freeze_store_word_keys_and_guards_the_cache() {
    // --- key arm: the door mints from the payload's word ---
    let base = json!({
        "cwd": "/repo",
        "pr": 4730u64,
        "head_sha": "aaaaaaaa1111",
        "pr_state": "OPEN",
        "slug": "o--r",
        "repo_slug": "o/r",
        "hold_probe_word": "Some(0):",
    });
    let key_with = |word: &str| {
        let mut payload = base.clone();
        payload
            .as_object_mut()
            .unwrap()
            .insert("freeze_store_word".into(), json!(word));
        crate::pr_status_facts::run_op("status-cache-key", &payload)
    };
    let host_a = key_with("http://host-a:18080");
    assert_ne!(
        host_a,
        key_with("http://host-b:18080"),
        "a changed store.remote_url must mint a different key"
    );
    assert_eq!(
        host_a,
        key_with("http://host-a:18080"),
        "the same store word mints the same key"
    );

    // Production omits the field; the fallback computes the word, and under
    // test the store resolves to the local file, so the omitted-field key
    // equals the "local" word's key.
    let omitted = crate::pr_status_facts::run_op("status-cache-key", &base);
    assert_eq!(
        omitted,
        key_with("local"),
        "the computed local word mints the omitted-field key"
    );
    assert_eq!(
        omitted,
        crate::pr_status_facts::run_op("status-cache-key", &base),
        "the fallback is stable across calls"
    );

    // --- serve arm: the pre-key serve guards on the row's stamp ---
    let dir = temp_cache_dir("freeze-word");
    let base_row = json!({
        "checkout_repo": "",
        "ts": now_secs(),
        "exit": 0,
        "output": {"head": "aaaaaaaa1111", "verdict": "pending"},
    });
    let word = crate::pr_status_facts::freeze_store_word();
    let mut stamped = base_row.clone();
    stamped
        .as_object_mut()
        .unwrap()
        .insert("freeze_store".into(), json!(word));
    write_row(&dir, "Owner--Repo-42-aaaaaaaa1111", &stamped);
    let served = |dir: &Path| {
        fresh_serve(
            &CaseProbe::zero_call("freeze store word"),
            dir,
            dir,
            "Owner/Repo",
            "Owner--Repo",
            "42",
            now_secs(),
            None,
        )
    };
    let aged = |dir: &Path| {
        aged_serve(
            dir,
            dir,
            "Owner--Repo",
            "42",
            now_secs(),
            900,
            "aaaaaaaa1111",
        )
    };
    assert!(
        served(&dir).is_some(),
        "a row minted under the resolved freeze store serves"
    );
    assert!(
        aged(&dir).is_some(),
        "the nudge ladder's aged serve rides the same stamp"
    );

    let mut foreign = base_row.clone();
    foreign
        .as_object_mut()
        .unwrap()
        .insert("freeze_store".into(), json!(format!("{word}-foreign")));
    write_row(&dir, "Owner--Repo-42-aaaaaaaa1111", &foreign);
    assert!(
        served(&dir).is_none(),
        "a row minted under another store must not answer"
    );
    assert!(
        aged(&dir).is_none(),
        "the aged serve refuses another store's row too"
    );

    write_row(&dir, "Owner--Repo-42-aaaaaaaa1111", &base_row);
    assert!(
        served(&dir).is_none(),
        "a pre-upgrade row carries no word and must not answer"
    );
    assert!(
        aged(&dir).is_none(),
        "the aged serve refuses a pre-upgrade row too"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The nudge ladder's reader: a row for the checkout's head younger than the
/// window serves with no network. Past the window, or for another head, the
/// caller falls through to the door.
#[test]
fn an_aged_serve_answers_inside_its_window_and_falls_through_past_it() {
    let dir = temp_cache_dir("aged");
    let head = "aaaaaaaa1111";
    seed_row(&dir, "Owner--Repo-42-aaaaaaaa1111", head);
    let at = |age: f64, head: &str| {
        aged_serve(&dir, &dir, "Owner--Repo", "42", now_secs() + age, 900, head)
    };
    let inside = at(600.0, head).expect("a row 10 minutes old serves a 15 minute window");
    assert!(inside.1.contains("\"cached\":true"), "{}", inside.1);
    assert!(
        at(1000.0, head).is_none(),
        "past the window the caller reads through the door"
    );
    assert!(
        at(600.0, "bbbbbbbb2222").is_none(),
        "a pushed head misses the old row"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_row_minted_in_another_repo_never_serves_the_home_checkout() {
    {
        let _lock = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = temp_cache_dir("mismatch");
        seed_row(&dir, "Owner--Repo-42-aaaaaaaa1111", "aaaaaaaa1111");
        assert!(
            fresh_serve(
                &CaseProbe::zero_call("zero-network serve"),
                &dir,
                &dir,
                "Owner/Repo",
                "Owner--Repo",
                "42",
                now_secs(),
                Some("bbbbbb2222"),
            )
            .is_none(),
            "a row minted for head A must not answer a wait on head B"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    let dir = temp_cache_dir("repo-scope");
    seed_row(&dir, "Docs--Repo-42-head", "head");
    let mut row = newest_row(&dir, "Docs--Repo", "42").unwrap();
    row.as_object_mut()
        .unwrap()
        .insert("checkout_repo".into(), json!("Code/Repo"));
    write_row(&dir, "Docs--Repo-42-head", &row);
    assert!(fresh_serve(
        &CaseProbe::zero_call("foreign checkout"),
        &dir,
        &dir,
        "Docs/Repo",
        "Docs--Repo",
        "42",
        now_secs(),
        None
    )
    .is_none());
    row.as_object_mut()
        .unwrap()
        .insert("checkout_repo".into(), json!("Docs/Repo"));
    write_row(&dir, "Docs--Repo-42-head", &row);
    assert!(fresh_serve(
        &CaseProbe::zero_call("home checkout"),
        &dir,
        &dir,
        "Docs/Repo",
        "Docs--Repo",
        "42",
        now_secs(),
        None
    )
    .is_some());
    row.as_object_mut().unwrap().remove("checkout_repo");
    write_row(&dir, "Docs--Repo-42-head", &row);
    assert!(newest_row(&dir, "Docs--Repo", "42").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_hold_only_or_outside_hold_or_zero_step_red_is_not_one_the_session_can_fix() {
    let red = |failures: Value, hold: Option<&str>| {
        fixable_red(&json!({"verdict": "red", "failures": failures, "ci_hold": hold}))
    };
    assert!(!red(json!([{"check": "ci-required"}]), Some("pr_hold")));
    assert!(red(
        json!([{"check": "build"}, {"check": "ci-required"}]),
        None
    ));
    assert!(!red(json!([{"check": "fno-sh-fresh"}]), None));
    // Every failed job proves no step ran (GitHub started no jobs, a failed
    // billing setup is the common one): no commit fixes it, so the park may
    // hold.
    assert!(!red(
        json!([
            {"check": "fno-sh", "job_id": "1", "steps_ran": 0},
            {"check": "docs-drift", "job_id": "2", "steps_ran": 0},
        ]),
        None
    ));
    // One entry that names a real failed step is work the session can do, so
    // the mixed red stays fixable and the park refuses.
    assert!(red(
        json!([
            {"check": "fno-sh", "job_id": "1", "steps_ran": 0},
            {"check": "build", "step": "cargo test"},
        ]),
        None
    ));
    // A missing proof (an unreadable or absent step count) keeps the red.
    assert!(red(json!([{"check": "fno-sh"}]), None));
    // Six failures, every row proved: five detailed zero-step rows plus a
    // truncation row carrying its own proof (the run-jobs read proved the
    // undetailed tail). No commit fixes any of them, so the park may hold.
    assert!(!red(
        json!([
            {"check": "fno-sh", "job_id": "1", "steps_ran": 0},
            {"check": "docs-drift", "job_id": "2", "steps_ran": 0},
            {"check": "build", "job_id": "3", "steps_ran": 0},
            {"check": "smoke", "job_id": "4", "steps_ran": 0},
            {"check": "pytest", "job_id": "5", "steps_ran": 0},
            {"check": "(1 more failing check(s) not detailed)", "steps_ran": 0},
        ]),
        None
    ));
    // The truncation row speaks for checks it does not name: without its own
    // proof (the undetailed tail ran a real step, or the run-jobs read
    // failed), the red stays fixable and the park refuses.
    assert!(red(
        json!([
            {"check": "fno-sh", "job_id": "1", "steps_ran": 0},
            {"check": "docs-drift", "job_id": "2", "steps_ran": 0},
            {"check": "build", "job_id": "3", "steps_ran": 0},
            {"check": "smoke", "job_id": "4", "steps_ran": 0},
            {"check": "pytest", "job_id": "5", "steps_ran": 0},
            {"check": "(1 more failing check(s) not detailed)"},
        ]),
        None
    ));
}

#[test]
fn the_warmer_names_the_repo_it_warms() {
    let dir = temp_cache_dir("warmer-repo");
    let capture = dir.join("argv");
    let exe = crate::write_exec_stub(
        &dir,
        "agent",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" \"marker=$FNO_FRONT_DOOR\" > '{}'\n",
            capture.display()
        ),
    );
    assert!(warmer_command(exe, &dir, "Docs/Repo", 469)
        .status()
        .unwrap()
        .success());
    let args = std::fs::read_to_string(capture).unwrap();
    assert!(args.lines().any(|arg| arg == "Docs/Repo#469"), "{args}");
    assert!(!args.lines().any(|arg| arg == "469"));
    assert!(
        args.contains("marker=1"),
        "an orphan must not read as typed"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
