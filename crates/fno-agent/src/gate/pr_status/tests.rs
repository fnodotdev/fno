use super::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pr_status")
}

fn load_fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(fixtures_dir().join(format!("{name}.json")))
        .unwrap_or_else(|e| panic!("fixture {name}: {e}"));
    serde_json::from_str(&text).unwrap()
}

/// A failure entry's job and zero-step proof.
#[derive(serde::Deserialize)]
struct ProofRow {
    job_id: Option<String>,
    steps_ran: Option<u64>,
}

fn proof_row(entry: &Value) -> ProofRow {
    serde_json::from_value(entry.clone()).unwrap()
}

/// A fixture's REST check run, written back out in the rollup spelling.
#[derive(serde::Deserialize, serde::Serialize)]
struct RestRun {
    name: Value,
    status: Value,
    conclusion: Value,
    #[serde(rename(deserialize = "started_at", serialize = "startedAt"))]
    started_at: Value,
    #[serde(rename(deserialize = "details_url", serialize = "detailsUrl"))]
    details_url: Value,
}

/// The run_jobs raw: a run's jobs response, keyed by run id.
#[derive(serde::Deserialize, Default)]
struct RunJobsRaw {
    run_jobs: Option<BTreeMap<String, Value>>,
}

/// Serves the fixture's raw gh responses off the same URL shapes the fake
/// runner matched on the Python side.
struct FakeGh {
    raw: Value,
    log_reads: AtomicUsize,
    log_args: std::sync::Mutex<Vec<String>>,
    /// Force the pulls read to fail with this stderr (refusal scenarios).
    pulls_fail: Option<String>,
    /// The GraphQL reply when the route chain asks `api graphql`; None is a
    /// fixture-miss Err.
    graphql_answer: Option<Value>,
    /// Force the graphql read to fail with this stderr.
    graphql_fail: Option<String>,
    /// Every probe call's args, oldest first, for asked-path assertions.
    calls: std::sync::Mutex<Vec<Vec<String>>>,
    /// Set by `refusing`: `rate_limit` serves this payload and every other
    /// call refuses with a 403 rate-limit stderr.
    rate_limit: Option<&'static str>,
}

impl FakeGh {
    /// A keyless-gh double: the rate_limit probe answers `payload`, and any
    /// other call is a 403 rate-limit refusal.
    fn refusing(payload: &'static str) -> Self {
        FakeGh {
            raw: Value::Null,
            log_reads: AtomicUsize::new(0),
            log_args: std::sync::Mutex::new(Vec::new()),
            pulls_fail: None,
            graphql_answer: None,
            graphql_fail: None,
            calls: std::sync::Mutex::new(Vec::new()),
            rate_limit: Some(payload),
        }
    }

    fn from_fixture(name: &str) -> Self {
        let fixture = load_fixture(name);
        FakeGh {
            raw: fixture["inputs"]["raw"].clone(),
            log_reads: AtomicUsize::new(0),
            log_args: std::sync::Mutex::new(Vec::new()),
            pulls_fail: None,
            graphql_answer: None,
            graphql_fail: None,
            calls: std::sync::Mutex::new(Vec::new()),
            rate_limit: None,
        }
    }

    /// A hand-built raw serving the same URL shapes a fixture's inputs.raw
    /// does; the truncation-proof cases build one per case.
    fn from_raw(raw: Value) -> Self {
        FakeGh {
            raw,
            log_reads: AtomicUsize::new(0),
            log_args: std::sync::Mutex::new(Vec::new()),
            pulls_fail: None,
            graphql_answer: None,
            graphql_fail: None,
            calls: std::sync::Mutex::new(Vec::new()),
            rate_limit: None,
        }
    }
}

impl GhProbe for FakeGh {
    fn run_gh(&self, _cwd: &Path, args: &[String]) -> Result<(bool, String, String), String> {
        let cmd = args.join(" ");
        self.calls.lock().unwrap().push(args.to_vec());
        if let Some(payload) = self.rate_limit {
            if cmd.contains("rate_limit") {
                return Ok((true, payload.to_string(), String::new()));
            }
            return Ok((
                false,
                String::new(),
                "gh: API rate limit exceeded (HTTP 403)".into(),
            ));
        }
        let serve = |v: &Value| (true, v.to_string(), String::new());
        // A forced failure wins over serving: the reviews path also contains
        // "/pulls/", so this arm is checked first.
        if let Some(stderr) = &self.pulls_fail {
            if cmd.contains("/pulls/") {
                return Ok((false, String::new(), stderr.clone()));
            }
        }
        if cmd.contains("graphql") {
            if let Some(stderr) = &self.graphql_fail {
                return Ok((false, String::new(), stderr.clone()));
            }
            if let Some(answer) = &self.graphql_answer {
                return Ok(serve(answer));
            }
            return Err(format!("fixture fake has no graphql answer: {cmd}"));
        }
        if cmd.contains("/reviews?per_page=") {
            let page: usize = cmd
                .rsplit("page=")
                .next()
                .unwrap_or("1")
                .trim()
                .parse()
                .unwrap_or(1);
            let pages = self.raw["review_pages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let body = pages.get(page - 1).cloned().unwrap_or_else(|| json!([]));
            return Ok(serve(&body));
        }
        if cmd.contains("/pulls/") {
            return Ok(serve(&self.raw["pulls"]));
        }
        if cmd.contains("/check-runs") && cmd.contains("page=") {
            let page: usize = cmd
                .rsplit("page=")
                .next()
                .unwrap_or("1")
                .trim()
                .parse()
                .unwrap_or(1);
            let pages = self.raw["check_runs_pages"].as_array().unwrap();
            let body = pages
                .get(page - 1)
                .cloned()
                .unwrap_or(serde_json::json!({"total_count": 0, "check_runs": []}));
            return Ok(serve(&body));
        }
        if cmd.contains("/actions/runs?head_sha=") {
            return Ok(serve(&self.raw["runs_listing"]));
        }
        if cmd.contains("/actions/runs/") && cmd.contains("/jobs?per_page=") {
            // A run is zero-job in the fixture iff a zero_rows entry names
            // its run id in the details URL; every other run has jobs.
            let run_id = cmd
                .split("/actions/runs/")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .next()
                .unwrap_or("");
            // A fixture carrying run_jobs answers by run id; a run it does
            // not name is a failed read.
            if let Some(by_run) = crate::lenient_de::parse::<RunJobsRaw>(&self.raw).run_jobs {
                return Ok(match by_run.get(run_id) {
                    Some(body) => serve(body),
                    None => (false, String::new(), "gh: Not Found".into()),
                });
            }
            let zero = self.raw["zero_rows"]
                .as_array()
                .map(|rows| {
                    rows.iter().any(|r| {
                        r.get("detailsUrl")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .contains(&format!("/runs/{run_id}"))
                    })
                })
                .unwrap_or(false);
            let total = if zero { 0 } else { 2 };
            return Ok(serve(
                &serde_json::json!({"total_count": total, "jobs": []}),
            ));
        }
        if cmd.ends_with("/status") {
            return Ok(serve(&self.raw["statuses"]));
        }
        if cmd.contains("/actions/jobs/") && cmd.ends_with("/logs") {
            self.log_reads.fetch_add(1, Ordering::SeqCst);
            *self.log_args.lock().unwrap() = args.to_vec();
            let job = cmd
                .rsplit("/jobs/")
                .next()
                .unwrap()
                .split('/')
                .next()
                .unwrap()
                .to_string();
            let failed = self.raw["failed_job_logs"]
                .get(&job)
                .and_then(Value::as_str);
            if let Some(stderr) = failed {
                return Ok((false, String::new(), stderr.to_string()));
            }
            let log = self.raw["job_logs"]
                .get(&job)
                .and_then(Value::as_str)
                .unwrap_or("");
            return Ok((true, log.to_string(), String::new()));
        }
        if cmd.contains("/actions/jobs/") {
            let job = cmd
                .rsplit("/jobs/")
                .next()
                .unwrap()
                .split('?')
                .next()
                .unwrap()
                .to_string();
            let steps = self.raw["job_steps"]
                .get(&job)
                .cloned()
                .unwrap_or(serde_json::json!([]));
            return Ok(serve(&serde_json::json!({ "steps": steps })));
        }
        if cmd.contains("rate_limit") {
            return Ok(serve(
                &serde_json::json!({ "resources": { "core": { "remaining": 10 } } }),
            ));
        }
        Err(format!("fixture fake has no answer for: {cmd}"))
    }
}

/// The assembled pr_json the fixture's raw responses produce: the same
/// construction the Python leg's fake runner drove at capture time.
fn pr_json_from(name: &str) -> Value {
    let fake = FakeGh::from_fixture(name);
    read_pr(&fake, Path::new("/tmp"), "Owner/Repo", 42, None).unwrap()
}

/// The composer replays the live-read fixtures: the payload it assembles and
/// the stderr lines it prints equal the golden, field for field and line for
/// line. Failure detail arrives resolved (its own collection is pinned by the
/// red fixture's collection test).
#[test]
fn composer_replays_the_goldens() {
    for name in [
        "green_settled",
        "draft_green_settled",
        "red_detailed_capped",
        "pending_mixed",
        "all_status_contexts",
        "zero_job_runs",
        "terminal_merged",
        "evals_gate_red_ci_green",
    ] {
        let fixture = load_fixture(name);
        let expected: Value =
            serde_json::from_str(fixture["expected"]["stdout"].as_str().unwrap()).unwrap();
        let inputs = crate::pr_status::compose::ComposeInputs {
            pr: "42".to_string(),
            pr_json: pr_json_from(name),
            rerun_recovery: fixture["inputs"]["rerun_recovery"].clone(),
            branch_history: fixture["inputs"]["branch_history"].clone(),
            optional_reviews: fixture["inputs"]["optional_reviews"].clone(),
            coverage_row: fixture["inputs"]["coverage_row"].clone(),
            hold_reason: fixture["inputs"]["hold_reason"].clone(),
            review_activity: fixture["inputs"]["review_activity"].clone(),
            receipt: fixture["inputs"]["receipt"].clone(),
            github_merge_blockers: fixture["inputs"]["github_merge_blockers"].clone(),
            merge_authority: fixture["inputs"]["merge_authority"].clone(),
            merge_execution: fixture["inputs"]["merge_execution"].clone(),
            failures: expected.get("failures").cloned().unwrap_or(Value::Null),
            review_lane: fixture["inputs"]["review_lane"].as_bool().unwrap_or(false),
            platform_incident: Value::Null,
            ci_tier_keeper: Value::Null,
            ci_unmeasured: Value::Null,
            runs_fingerprint: Value::Null,
        };
        let (code, payload, stderr) = crate::pr_status::compose::compose_payload(&inputs);
        assert_eq!(
            code,
            fixture["expected"]["exit"].as_i64().unwrap() as i32,
            "{name}: exit"
        );
        assert_eq!(payload, expected, "{name}: payload");
        let expected_lines: Vec<String> = fixture["expected"]["stderr_lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(stderr, expected_lines, "{name}: stderr");
    }

    // A failed StatusContext is a real red; the docs-pair shape a hand-rolled
    // jq conclusion read misreports as green. The row shape is the
    // projection's (context key, uppercased state, no conclusion key). A
    // non-coverage failure reads red; a failed fno/review-coverage status
    // drops out of the generic CI filter, and zero real check-runs never
    // reads green.
    for (rollup, expected) in [
        (
            vec![
                json!({"context": "docs-build", "state": "FAILURE"}),
                json!({"context": "vercel", "state": "SUCCESS"}),
            ],
            ("red", 1),
        ),
        (
            vec![json!({"context": "fno/review-coverage", "state": "FAILURE"})],
            ("unknown", 3),
        ),
    ] {
        let (verdict, code, _counts) = verdict_for(&generic_ci_rollup(&rollup));
        assert_eq!((verdict.as_str(), code), expected, "failed status verdict");
    }

    // A run GitHub listed before its first job: the finished rows alone read
    // green, so the run still going holds the verdict pending.
    {
        let mut fake = FakeGh::from_fixture("green_settled");
        if let Some(raw) = fake.raw.as_object_mut() {
            raw.insert(
                "runs_listing".into(),
                json!({"workflow_runs": [{
                    "id": 9001, "name": "ci-required",
                    "path": ".github/workflows/ci-required.yml",
                    "status": "in_progress", "conclusion": null,
                    "created_at": "2026-12-22T14:41:25Z",
                    "html_url": "https://github.com/Owner/Repo/actions/runs/9001",
                }]}),
            );
        }
        let pr_json = read_pr(&fake, Path::new("/tmp"), "Owner/Repo", 42, None).unwrap();
        let rollup = pr_json
            .pointer("/statusCheckRollup")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let (verdict, code, _counts) = verdict_for(&generic_ci_rollup(&rollup));
        assert_eq!(
            (verdict.as_str(), code),
            ("pending", 2),
            "run with no job yet"
        );
    }

    {
        for (name, expected) in [
            ("green_settled", "green"),
            ("pending_mixed", "pending"),
            ("red_detailed_capped", "red"),
        ] {
            let probe = FakeGh::from_fixture(name);
            let (_, payload) =
                merge_checks_payload(&probe, Path::new("/tmp"), "Owner/Repo", 42).unwrap();
            assert_eq!(
                payload.pointer("/verdict"),
                Some(&json!(expected)),
                "{name}"
            );
            assert!(payload.get("ready").is_none());
            assert!(payload.get("merge_decision").is_none());
        }
        let probe = FakeGh::refusing(r#"{"resources":{}}"#);
        assert!(merge_checks_payload(&probe, Path::new("/tmp"), "Owner/Repo", 42).is_err());
    }
}

/// The red fixture's collection, replayed directly: the zero-step proof
/// lands only on entries whose job object proves an empty steps array, and
/// the truncation row carries it only when every undetailed job proves one
/// too. The composer feeds detail in resolved; this is the collection pin
/// its doc comment names.
#[test]
fn the_red_fixture_collection_carries_the_zero_step_proof_only_where_proved() {
    // collect_failures reads the rollup shape (detailsUrl, startedAt), the
    // rows production selects failing from, so the fixture's REST rows are
    // lifted the way the composer lifts them.
    let to_rollup = |cr: &Value| {
        let run: RestRun = serde_json::from_value(cr.clone()).unwrap();
        serde_json::to_value(run).unwrap()
    };
    let failing: Vec<Value> = load_fixture("red_detailed_capped")
        .pointer("/inputs/raw/check_runs_pages/0/check_runs")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(to_rollup)
        .filter(|c| classify_check(c) == "fail" && has_settled_marker(c))
        .collect();
    assert_eq!(failing.len(), 6, "the red fixture's failing checks");
    let fake = FakeGh::from_fixture("red_detailed_capped");
    let out = collect_failures(
        &fake,
        Path::new("/tmp"),
        "Owner--Repo",
        &failing,
        &BTreeMap::new(),
    );
    assert_eq!(out.len(), 6, "five details plus the N-more row");
    // Entries with a runner log name the failed work and carry no proof; the
    // two logless routes (an unavailable log, an empty one) read the job
    // object and carry it, because its steps block is empty. The fake serves
    // no run jobs, so the truncation row stays proof-free and the red stays
    // fixable.
    assert_eq!(
        out.first(),
        Some(&json!({"check": "smoke", "job_id": "2001"})),
        "a runner-log entry carries no proof"
    );
    assert_eq!(
        out.get(1),
        Some(&json!({"check": "pytest", "job_id": "2002"})),
        "a runner-log entry carries no proof"
    );
    let proved = |id: &str| {
        out.iter()
            .map(proof_row)
            .any(|row| row.job_id.as_deref() == Some(id) && row.steps_ran == Some(0))
    };
    assert!(
        proved("2003"),
        "the log-unavailable route carries the proof"
    );
    assert!(proved("2004"), "the empty-log route carries the proof");
    assert!(proved("2005"), "the empty-log route carries the proof");
    assert!(
        out.last().is_some_and(|e| proof_row(e).steps_ran.is_none()),
        "no run jobs served, so the truncation row stays proof-free"
    );

    // The truncation row speaks for checks it does not name, so its proof
    // needs the undetailed tail proved as well: each run it spans read once,
    // every undetailed job proving an empty steps array. A job that ran a
    // real step, a job the response omits, or a non-Actions check keeps the
    // row proof-free, and with it the whole red.
    let check = |run: u64, job: u64| {
        json!({
            "conclusion": "failure",
            "detailsUrl": format!("https://github.com/Owner/Repo/actions/runs/{run}/job/{job}"),
            "name": format!("job-{job}"),
            "startedAt": "2026-09-25T00:00:00Z",
            "status": "completed",
        })
    };
    let raw = |run_jobs: Value| {
        json!({
            "failed_job_logs": {
                "3001": "gh: exit 4, secondary rate limit",
                "3002": "gh: exit 4, secondary rate limit",
                "3003": "gh: exit 4, secondary rate limit",
                "3004": "gh: exit 4, secondary rate limit",
                "3005": "gh: exit 4, secondary rate limit",
            },
            "job_steps": {},
            "run_jobs": run_jobs,
        })
    };
    let empty = |id: u64| json!({"id": id, "steps": []});
    let real = |id: u64| json!({"id": id, "steps": [{"conclusion": "failure", "name": "build", "number": 1}]});
    let jobs = |rows: Vec<Value>| json!({"total_count": rows.len(), "jobs": rows});
    let commit_status = json!({
        "context": "deploy",
        "state": "FAILURE",
    });
    let cases: [(&str, Vec<Value>, Value, bool); 6] = [
        (
            "every undetailed job proves an empty steps array",
            vec![check(1, 3006)],
            json!({"1": jobs(vec![empty(3006)])}),
            true,
        ),
        (
            "the undetailed job ran a real step",
            vec![check(1, 3006)],
            json!({"1": jobs(vec![real(3006)])}),
            false,
        ),
        (
            "the undetailed job is missing from the run's jobs",
            vec![check(1, 3006)],
            json!({"1": jobs(vec![empty(3005)])}),
            false,
        ),
        (
            "a non-Actions check cannot prove zero steps",
            vec![commit_status],
            json!({"1": jobs(vec![empty(3006)])}),
            false,
        ),
        (
            "two runs, every job with zero steps",
            vec![check(1, 3006), check(2, 3007)],
            json!({"1": jobs(vec![empty(3006)]), "2": jobs(vec![empty(3007)])}),
            true,
        ),
        (
            "two runs, the second with a real step",
            vec![check(1, 3006), check(2, 3007)],
            json!({"1": jobs(vec![empty(3006)]), "2": jobs(vec![real(3007)])}),
            false,
        ),
    ];
    for (why, undetailed, run_jobs, row_proved) in cases {
        let mut failing: Vec<Value> = (3001..=3005).map(|job| check(1, job)).collect();
        failing.extend(undetailed);
        let fake = FakeGh::from_raw(raw(run_jobs));
        let out = collect_failures(
            &fake,
            Path::new("/tmp"),
            "Owner--Repo",
            &failing,
            &BTreeMap::new(),
        );
        assert_eq!(out.len(), 6, "{why}");
        for entry in out.iter().take(5) {
            assert_eq!(
                proof_row(entry).steps_ran,
                Some(0),
                "a detailed log-unavailable row carries the proof: {why}"
            );
        }
        assert_eq!(
            proof_row(out.last().unwrap()).steps_ran.is_some(),
            row_proved,
            "the truncation row's proof: {why}"
        );
    }
}

/// The ci-required aggregate is GitHub's own AND of the required set, so a
/// settled-success aggregate anchors green while a sibling row still reads
/// pending. The REST-shaped rows carry the workflow key and the GraphQL-shaped
/// rows do not (premise P5): the anchor keys on the name arm either way.
/// Absent, pending, or failed aggregates keep today's verdict, and a failing
/// sibling still reads red.
#[test]
fn the_ci_required_aggregate_anchors_green_over_pending_siblings() {
    let rest_aggregate = json!({
        "name": "ci-required",
        "workflow": ".github/workflows/ci-required.yml",
        "status": "COMPLETED",
        "conclusion": "SUCCESS",
        "startedAt": "2026-12-09T23:41:53Z",
    });
    let graphql_aggregate = json!({
        "name": "ci-required",
        "status": "COMPLETED",
        "conclusion": "SUCCESS",
        "startedAt": "2026-12-09T23:41:53Z",
        "detailsUrl": "https://github.com/fnodotdev/fno/actions/runs/1",
    });
    let pending_sibling = json!({
        "name": "docs",
        "workflow": ".github/workflows/docs.yml",
        "status": "IN_PROGRESS",
        "startedAt": "2026-12-09T23:40:00Z",
    });
    let graphql_sibling = json!({
        "name": "docs",
        "status": "QUEUED",
        "startedAt": "2026-12-09T23:40:00Z",
    });
    for (rollup, expected) in [
        (
            vec![rest_aggregate.clone(), pending_sibling.clone()],
            ("green", 0, true),
        ),
        (vec![pending_sibling.clone()], ("pending", 2, false)),
        (
            vec![
                rest_aggregate.clone(),
                json!({"name": "docs", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-09T23:39:00Z"}),
            ],
            ("red", 1, false),
        ),
        (
            vec![
                json!({"name": "ci-required", "status": "IN_PROGRESS", "startedAt": "2026-12-09T23:41:00Z"}),
                pending_sibling.clone(),
            ],
            ("pending", 2, false),
        ),
        (vec![graphql_aggregate, graphql_sibling], ("green", 0, true)),
    ] {
        let (verdict, code, counts) = verdict_for(&generic_ci_rollup(&rollup));
        assert_eq!(
            (verdict.as_str(), code),
            (expected.0, expected.1),
            "aggregate anchor verdict"
        );
        assert_eq!(
            counts
                .pointer("/aggregate_anchored")
                .and_then(Value::as_bool),
            Some(expected.2),
            "aggregate anchor flag"
        );
    }
}

/// A cancelled run whose jobs started after the passing run's jobs must not
/// flip the read: the passing row keeps the slot (check_supersession keeps a
/// settled row over a newer taken-away), the verdict is green, and the
/// "produced no result" note stays silent because the note reads the deduped
/// rows, not the raw rollup.
#[test]
fn a_cancelled_run_never_kicks_a_passing_run_off_the_slot() {
    let pr_json = json!({
        "number": 4649,
        "state": "OPEN",
        "headRefOid": "9d52b776efb6ff12bed70be16ed4e4617a394be2",
        "statusCheckRollup": [
            {"name": "guards", "workflow": "guards", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-11-07T18:56:37Z"},
            {"name": "guards", "workflow": "guards", "status": "COMPLETED", "conclusion": "CANCELLED", "startedAt": "2026-11-07T18:57:30Z"}
        ]
    });
    let inputs = crate::pr_status::compose::ComposeInputs {
        pr: "4649".to_string(),
        pr_json,
        rerun_recovery: Value::Null,
        branch_history: Value::Null,
        optional_reviews: json!({
            "optional_reviews": [],
            "optional_reviews_unresolved": 0,
            "optional_reviews_resolved_unchanged": 0,
        }),
        coverage_row: Value::Null,
        hold_reason: Value::Null,
        review_activity: Value::Null,
        receipt: Value::Null,
        github_merge_blockers: Value::Null,
        merge_authority: Value::Null,
        merge_execution: Value::Null,
        failures: Value::Null,
        review_lane: false,
        platform_incident: Value::Null,
        ci_tier_keeper: Value::Null,
        ci_unmeasured: Value::Null,
        runs_fingerprint: Value::Null,
    };
    let (code, payload, stderr) = crate::pr_status::compose::compose_payload(&inputs);
    assert_eq!(code, 0);
    assert_eq!(
        payload.get("verdict").and_then(Value::as_str),
        Some("green")
    );
    assert_eq!(payload.get("settled").and_then(Value::as_bool), Some(true));
    assert!(
        !stderr.iter().any(|l| l.contains("produced no result")),
        "the cancelled history row must not read as an absent check: {stderr:?}"
    );
}

/// The compose gates `ready` on the head's own CI verdict, not only on the
/// receipt: an attempt in flight reads ready:false naming the hold even
/// while GitHub has not computed mergeStateStatus (the merge-blocker op
/// never runs in that window, so no supplied blocker names it). This is the
/// 2026-11-10 incident's shape, closed at the last layer that could still
/// read ready:true.
#[test]
fn an_in_flight_rerun_reads_ready_false_even_before_the_merge_state_arrives() {
    let pr_json = json!({
        "number": 9,
        "state": "OPEN",
        "headRefOid": "abc123def456",
        "statusCheckRollup": [
            {"name": "cli-ci", "workflow": "cli-ci", "status": "IN_PROGRESS", "conclusion": Value::Null},
        ],
    });
    let inputs = crate::pr_status::compose::ComposeInputs {
        pr: "9".to_string(),
        pr_json,
        rerun_recovery: Value::Null,
        branch_history: Value::Null,
        optional_reviews: json!({
            "optional_reviews": [],
            "optional_reviews_unresolved": 0,
            "optional_reviews_resolved_unchanged": 0,
        }),
        coverage_row: Value::Null,
        hold_reason: Value::Null,
        review_activity: Value::Null,
        receipt: json!({"outcome": "authorized", "blockers": []}),
        github_merge_blockers: Value::Null,
        merge_authority: Value::Null,
        merge_execution: Value::Null,
        failures: Value::Null,
        review_lane: false,
        platform_incident: Value::Null,
        ci_tier_keeper: Value::Null,
        ci_unmeasured: Value::Null,
        runs_fingerprint: Value::Null,
    };
    let (code, payload, _stderr) = crate::pr_status::compose::compose_payload(&inputs);
    assert_eq!(code, 2, "an in-flight rerun reads pending");
    assert_eq!(payload["ready"].as_bool(), Some(false));
    assert_eq!(payload["ready_blockers"], json!(["ci_pending"]));
    assert_eq!(payload["verdict"].as_str(), Some("pending"));
}

/// A green, settled PR composer input: the one fixture both new next_action
/// tests share, so each only has to vary the receipt.
fn green_pr_inputs(receipt: Value) -> crate::pr_status::compose::ComposeInputs {
    let pr_json = json!({
        "number": 42,
        "state": "OPEN",
        "headRefOid": "deadbeefcafe0123456789abcdef012345678",
        "statusCheckRollup": [
            {"name": "ci-required", "workflow": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"},
        ],
    });
    crate::pr_status::compose::ComposeInputs {
        pr: "42".to_string(),
        pr_json,
        rerun_recovery: Value::Null,
        branch_history: Value::Null,
        optional_reviews: json!({
            "optional_reviews": [],
            "optional_reviews_unresolved": 0,
            "optional_reviews_resolved_unchanged": 0,
        }),
        coverage_row: Value::Null,
        hold_reason: Value::Null,
        review_activity: Value::Null,
        receipt,
        github_merge_blockers: Value::Null,
        merge_authority: Value::Null,
        merge_execution: Value::Null,
        failures: Value::Null,
        review_lane: false,
        platform_incident: Value::Null,
        ci_tier_keeper: Value::Null,
        ci_unmeasured: Value::Null,
        runs_fingerprint: Value::Null,
    }
}

/// Every blocker code the gate can raise, paired with the class
/// authorized_merge.rs gives it today, and the word next_action must print.
/// The word follows who clears the code: the PR's own author (fix), or a
/// person, a freeze, or time itself (held). A few held-class codes are
/// author-clearable despite the class - a missing Docs line, a red merge
/// result, every shape of red CI, and a missing or uncovered review - and
/// this table is what proves it, one row per code, so a future code lands
/// in the table before it ships.
///
/// A missing or uncovered review is the author's own work, not a wait:
/// `review_coverage_uncovered`'s detail already names the command to run
/// (`/fno:review --comment`, or the approve command for a person-gated
/// read), and `review_not_posted` self-clears on the next
/// `fno do pr publish-review` a push already triggers. `review_in_flight`
/// stays held - the author's part is done, and only the review already
/// running finishes it.
const BLOCKER_WORD_TABLE: &[(&str, &str, &str)] = &[
    // Author-clearable: the PR's own next push, edit, rebase, or command
    // clears it.
    ("docs_line_missing", "held", "fix"),
    ("red_merge_result", "held", "fix"),
    ("ci_red", "held", "fix"),
    ("ci_red", "refused", "fix"),
    ("ci_cancelled_retrigger", "held", "fix"),
    ("commit_status_red", "held", "fix"),
    ("ci_pending", "held", "held"),
    ("stacked_base", "refused", "fix"),
    ("auto_merge_disabled", "refused", "fix"),
    ("per_run_no_merge", "refused", "fix"),
    ("node_unbound", "refused", "fix"),
    ("outside_pr", "refused", "fix"),
    ("main_red", "refused", "fix"),
    ("plan_fidelity_refused", "refused", "fix"),
    ("review_coverage_uncovered", "held", "fix"),
    ("review_not_posted", "held", "fix"),
    // Held: only a person, a freeze, a review already running, or GitHub
    // itself clears it.
    ("pr_hold", "held", "held"),
    ("review_refused", "held", "held"),
    ("blocked_by", "held", "held"),
    ("merge_freeze", "held", "held"),
    ("rule", "held", "held"),
    ("dispatch_hold", "held", "held"),
    ("review_in_flight", "held", "held"),
    ("visual_approval", "held", "held"),
    ("visual_look_pending", "held", "held"),
    ("visual_declined", "held", "held"),
    ("stub_manifest_unreconciled", "held", "held"),
    ("base_overlap", "held", "held"),
    ("github_blocked", "held", "held"),
];

/// One declaration, every shape next_action can take: each table row (a
/// blocker code and class), plus the four shapes a code/class row cannot
/// express - unknown (names the reference, never a guessed fix), ready
/// (the merge command itself), and terminal (its own state, overriding
/// any blocker still on the receipt).
#[test]
fn next_action_covers_every_shape() {
    for (code, class, word) in BLOCKER_WORD_TABLE {
        let inputs = green_pr_inputs(json!({
            "outcome": "held",
            "blockers": [{"code": code, "class": class, "detail": "detail"}],
        }));
        let (_, payload, _) = crate::pr_status::compose::compose_payload(&inputs);
        let next_action = payload["next_action"].as_str().unwrap_or("");
        let prefix = format!("{word}: ");
        assert!(
            next_action.starts_with(&prefix),
            "{code} ({class}): next_action {next_action:?} does not start with {prefix:?}"
        );
    }

    let inputs = green_pr_inputs(json!({
        "outcome": "held",
        "blockers": [{
            "code": "review_coverage_unknown",
            "class": "unknown",
            "detail": "the coverage read panicked",
        }],
    }));
    let (_, payload, _) = crate::pr_status::compose::compose_payload(&inputs);
    assert_eq!(payload["ready"].as_bool(), Some(false));
    assert_eq!(
        payload["next_action"].as_str(),
        Some("open skills/ship/references/check.md: the coverage read panicked")
    );

    let inputs = green_pr_inputs(json!({"outcome": "authorized", "blockers": []}));
    let (_, payload, _) = crate::pr_status::compose::compose_payload(&inputs);
    assert_eq!(payload["ready"].as_bool(), Some(true));
    assert_eq!(payload["next_action"].as_str(), Some("fno do pr merge 42"));

    let mut inputs = green_pr_inputs(json!({
        "outcome": "held",
        "blockers": [{"code": "pr_terminal", "class": "held", "detail": "PR 42 is already merged; nothing to merge"}],
    }));
    inputs.pr_json["state"] = json!("MERGED");
    let (_, payload, _) = crate::pr_status::compose::compose_payload(&inputs);
    assert_eq!(
        payload["next_action"].as_str(),
        Some("none: PR 42 is already MERGED")
    );
}

/// The refused read composes the error payload: exit 4, the reason field,
/// the rate-limit class, and the one stderr line.
#[test]
fn composer_replays_the_refusal() {
    let fixture = load_fixture("rest_refusal_rate_limit");
    let reason = RestReason {
        text: fixture["inputs"]["fetch_stderr"]
            .as_str()
            .unwrap()
            .to_string(),
        rate_limit_class: fixture["inputs"]["rate_limit_class"]
            .as_str()
            .unwrap()
            .to_string(),
    };
    let (code, payload, stderr) = crate::pr_status::compose::error_payload("42", &reason);
    assert_eq!(code, 4);
    let expected: Value =
        serde_json::from_str(fixture["expected"]["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(payload, expected, "error payload");
    let expected_lines: Vec<String> = fixture["expected"]["stderr_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(stderr, expected_lines, "error stderr");
}

/// The 2026-11-09 iMac refusal: a keyless `gh` reads GitHub's anonymous
/// 60-request bucket. It must classify as a local auth fault with no
/// rate-limit class, so no caller writes the shared fleet hold. The same
/// classifier words a 404 by the read that answered it.
#[test]
fn a_refusal_is_classed_by_its_cause_and_its_read() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_STATE_DIR", state.path());
    let probe = FakeGh::refusing(
        r#"{"resources":{"core":{"limit":60,"remaining":59,"reset":1794300000}}}"#,
    );
    let stderr = "gh: API rate limit exceeded for 203.0.113.7. (HTTP 403)";
    let reason = crate::pr_status::rest_reason(&probe, Path::new("/tmp"), stderr);
    std::env::remove_var("FNO_STATE_DIR");
    assert_eq!(reason.rate_limit_class, "", "no class, so no hold");
    assert!(reason.text.contains("no token here"), "{}", reason.text);

    // A 404 on a read other than the PR itself names that read and stops
    // telling the caller to check the PR number: the PR read already answered.
    let not_found = "gh: Not Found (HTTP 404)";
    for (path, label) in [
        (
            "repos/o/r/commits/abc/check-runs?per_page=100&page=1",
            "check-runs",
        ),
        ("repos/o/r/commits/abc/status", "status"),
    ] {
        let named = rest_reason_for(&probe, Path::new("/tmp"), not_found, read_label(path));
        assert!(
            named.text.contains(&format!("on the {label} read")),
            "{}",
            named.text
        );
        assert!(
            !named.text.contains("Check the PR number"),
            "{}",
            named.text
        );
    }
    let pr = rest_reason_for(
        &probe,
        Path::new("/tmp"),
        not_found,
        read_label("repos/o/r/pulls/7"),
    );
    assert!(pr.text.contains("Check the PR number"), "{}", pr.text);
}

/// The pinned read: `--expect-head` turns a settled answer about another
/// head into a refusal that names the mismatch. A merged PR kept answering
/// settled for a watcher armed on a later push; the pin is the refusal.
#[test]
fn the_pinned_read_refuses_any_answer_about_another_head() {
    let mut merged = json!({
        "pr": "1068",
        "head": "37deafc2abcdef",
        "pr_state": "MERGED",
        "settled": true,
        "verdict": "green",
        "ready": true,
        "ready_blockers": [],
    });
    let note = crate::pr_status::compose::apply_expect_head(
        merged.as_object_mut().unwrap(),
        "aaaaaaaaaaaa1234",
    )
    .expect("the heads differ, so the pin applies");
    assert_eq!(
        merged["settled"],
        json!(false),
        "the named sha is not tested"
    );
    assert_eq!(
        merged["head_mismatch"]["expected"],
        json!("aaaaaaaaaaaa1234")
    );
    assert_eq!(merged["head_mismatch"]["actual"], json!("37deafc2abcdef"));
    assert_eq!(merged["ready"], json!(false));
    assert_eq!(merged["ready_blockers"], json!(["head_mismatch"]));
    assert!(note.contains("PR 1068 is MERGED at 37deafc2abcd"), "{note}");
    assert!(note.contains("will never test aaaaaaaaaaaa"), "{note}");

    // A matching pin mutates nothing; the compare is case-insensitive.
    let mut open = json!({
        "pr": "9",
        "head": "37deafc2abcdef",
        "pr_state": "OPEN",
        "settled": true,
        "ready": true,
        "ready_blockers": [],
    });
    let matched = crate::pr_status::compose::apply_expect_head(
        open.as_object_mut().unwrap(),
        "37DEAFC2ABCDEF",
    );
    assert!(matched.is_none(), "a match is a pass");
    assert_eq!(open["settled"], json!(true), "a match mutates nothing");

    // A pin spelled as a 7+ hex prefix of the head matches; shorter or
    // diverging prefixes still mismatch.
    for pin in ["37deafc", "37DEAFC2A"] {
        let mut o = open.clone();
        assert!(
            crate::pr_status::compose::apply_expect_head(o.as_object_mut().unwrap(), pin).is_none(),
            "{pin} names the head"
        );
    }
    for pin in ["37deaf", "37deafd", ""] {
        let mut o = open.clone();
        crate::pr_status::compose::apply_expect_head(o.as_object_mut().unwrap(), pin);
        assert_eq!(o["settled"], json!(false), "{pin:?} does not name the head");
    }

    // A short hex pin names the floor it missed.
    let mut short_pin = open.clone();
    let note =
        crate::pr_status::compose::apply_expect_head(short_pin.as_object_mut().unwrap(), "37deaf")
            .expect("a 6-char pin does not name the head");
    assert!(
        note.contains("at least 7 hex characters"),
        "the refusal names the floor: {note}"
    );

    // An unreadable head (a degraded serve) cannot verify the pin: refused.
    let mut degraded = json!({"pr": "9", "head": Value::Null, "settled": false});
    let note = crate::pr_status::compose::apply_expect_head(
        degraded.as_object_mut().unwrap(),
        "aaaaaaaaaaaa1234",
    )
    .expect("no head provable, so the pin cannot pass");
    assert!(note.contains("names no head"), "{note}");
}

/// A secondary refusal on a REST read opens the fleet backoff, so the other
/// sessions on the bucket park. The local `gh budget:` line carries no HTTP
/// marker and opens nothing.
#[test]
fn a_secondary_refusal_opens_the_fleet_backoff() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::env::set_var("FNO_GH_BUDGET_TEST_ARMED", "1");
    let healthy = r#"{"resources":{"core":{"limit":5000,"remaining":4900,"reset":1794300000}}}"#;
    let read = |stderr: &str| {
        let state = tempfile::tempdir().unwrap();
        std::env::set_var("FNO_STATE_DIR", state.path());
        let probe = FakeGh::refusing(healthy);
        let reason = crate::pr_status::rest_reason(&probe, Path::new("/tmp"), stderr);
        let snap = crate::gh_budget::snapshot(
            &crate::gh_budget::ledger_path(),
            crate::gh_budget::now_ms(),
        );
        std::env::remove_var("FNO_STATE_DIR");
        (reason, snap)
    };
    let (reason, snap) = read("gh: You have exceeded a secondary rate limit. (HTTP 403)");
    let (local, local_snap) = read("gh budget: rate limit hold, retry later");
    std::env::remove_var("FNO_GH_BUDGET_TEST_ARMED");
    assert_eq!(reason.rate_limit_class, "secondary");
    assert!(snap.backoff_remaining_s > 0, "the refusal opens a backoff");
    assert_eq!(snap.refusal_kind, "secondary");
    assert_eq!(local.rate_limit_class, "secondary");
    assert_eq!(local_snap.backoff_remaining_s, 0, "no HTTP marker, no hold");
}

/// A rate-limited REST read answers through the GraphQL route inside the
/// same call: the rollup query maps to the pr_json shape and the verdict
/// reads off it. Tonight's specimen: `pr status` printed a backoff stale
/// row while one GraphQL query showed the PR fully green (and merged).
#[test]
fn a_rate_limited_read_answers_through_the_graphql_route() {
    let mut fake = FakeGh::from_fixture("green_settled");
    fake.pulls_fail = Some("gh: API rate limit exceeded for user ID 1 (HTTP 403)".to_string());
    fake.graphql_answer = Some(json!({
        "data": {"repository": {"pullRequest": {
            "number": 42,
            "state": "OPEN",
            "merged": false,
            "mergedAt": null,
            "url": "https://github.com/Owner/Repo/pull/42",
            "body": "the body",
            "headRefOid": "b41ac4bfeedface0123456789abcdef012345678",
            "headRefName": "feature/route-chain",
            "baseRefName": "main",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "statusCheckRollup": {"totalCount": 1, "nodes": [
                {"__typename": "CheckRun", "name": "ci", "status": "COMPLETED",
                 "conclusion": "SUCCESS", "startedAt": "2026-09-25T00:00:00Z",
                 "detailsUrl": "https://github.com/Owner/Repo/actions/runs/1/job/1001"}
            ]},
        }}}
    }));
    let pr_json = read_pr_routes(&fake, Path::new("/tmp"), "Owner/Repo", 42, None).unwrap();
    assert_eq!(pr_json.get("state"), Some(&json!("OPEN")));
    assert_eq!(
        pr_json.get("headRefOid"),
        Some(&json!("b41ac4bfeedface0123456789abcdef012345678"))
    );
    assert_eq!(
        pr_json.get("transport"),
        Some(&json!("graphql")),
        "the route is named"
    );
    let rollup = pr_json
        .get("statusCheckRollup")
        .and_then(Value::as_array)
        .unwrap();
    let (verdict, code, _) = verdict_for(&generic_ci_rollup(rollup));
    assert_eq!(
        (verdict.as_str(), code),
        ("green", 0),
        "the verdict answers"
    );
    let calls = fake.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|a| a.contains(&"api".to_string()) && a.contains(&"graphql".to_string())),
        "the graphql route ran: {calls:?}"
    );
}

/// A red made only of the ci-required aggregate under a live owner hold reads
/// code green plus the hold; a real failing row beside it stays a bare red.
#[test]
fn a_hold_only_red_reports_code_green_and_the_hold() {
    let compose = |rollup: Value, blockers: Value| {
        let inputs = crate::pr_status::compose::ComposeInputs {
            pr: "1346".to_string(),
            pr_json: json!({
                "number": 1346,
                "state": "OPEN",
                "headRefOid": "9d52b776efb6ff12bed70be16ed4e4617a394be2",
                "statusCheckRollup": rollup,
            }),
            rerun_recovery: Value::Null,
            branch_history: Value::Null,
            optional_reviews: Value::Null,
            coverage_row: Value::Null,
            hold_reason: Value::Null,
            review_activity: Value::Null,
            receipt: json!({"blockers": blockers}),
            github_merge_blockers: Value::Null,
            merge_authority: Value::Null,
            merge_execution: Value::Null,
            failures: Value::Null,
            review_lane: false,
            platform_incident: Value::Null,
            ci_tier_keeper: Value::Null,
            ci_unmeasured: Value::Null,
            runs_fingerprint: Value::Null,
        };
        crate::pr_status::compose::compose_payload(&inputs)
    };
    let code_ok = json!({"name": "build", "workflow": "ci", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-17T08:00:00Z", "completedAt": "2026-12-17T08:05:00Z"});
    let aggregate = json!({"name": "ci-required", "workflow": "ci-required", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-17T08:06:00Z", "completedAt": "2026-12-17T08:06:05Z"});
    let code_bad = json!({"name": "build", "workflow": "ci", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-17T08:00:00Z", "completedAt": "2026-12-17T08:05:00Z"});
    let hold = json!([{"code": "pr_hold", "class": "held", "detail": "the owner holds PR #1346"}]);

    let (exit, payload, stderr) = compose(json!([code_ok, aggregate]), hold.clone());
    assert_eq!(exit, 1, "the CI exit code is untouched");
    assert_eq!(payload.pointer("/verdict"), Some(&json!("red")));
    assert_eq!(payload.pointer("/code_verdict"), Some(&json!("green")));
    assert_eq!(
        payload.pointer("/ci_hold"),
        Some(&json!("the owner holds PR #1346"))
    );
    assert!(
        stderr
            .first()
            .is_some_and(|line| line.contains("red(code green, HELD by pr-hold)")),
        "{stderr:?}"
    );

    let (_, payload, _) = compose(json!([code_bad, aggregate]), hold);
    assert_eq!(
        payload.pointer("/ci_hold"),
        None,
        "a real failure stays a bare red"
    );
    let (_, payload, _) = compose(json!([code_ok, aggregate]), json!([]));
    assert_eq!(payload.pointer("/ci_hold"), None, "no hold, no hold fact");
}

#[test]
fn rerun_recovery_reads_each_earlier_attempt_by_number() {
    struct AttemptGh(std::sync::Mutex<Vec<String>>);
    impl GhProbe for AttemptGh {
        fn run_gh(&self, _cwd: &Path, args: &[String]) -> GhReply {
            let path = args.get(1).cloned().unwrap_or_default();
            self.0.lock().unwrap().push(path.clone());
            let body = if path.ends_with("/runs/7/attempts/1") {
                json!({"run_attempt": 1, "conclusion": "failure"})
            } else if path.ends_with("/runs/7/attempts/1/jobs?per_page=100") {
                json!({"jobs": [{"name": "cargo test", "conclusion": "failure"}]})
            } else {
                return Ok((false, String::new(), "gh: Not Found (HTTP 404)".into()));
            };
            Ok((true, body.to_string(), String::new()))
        }
    }
    let gh = AttemptGh(std::sync::Mutex::new(Vec::new()));
    let runs = [json!({"id": 7, "conclusion": "success", "run_attempt": 2})];
    let fact = seams::rerun_recovery(&gh, Path::new("."), "o/r", "abc", Some(&runs[..]), None);
    assert_eq!(fact, json!({"recovered": true, "failed": ["cargo test"]}));
    assert_eq!(
        *gh.0.lock().unwrap(),
        [
            "repos/o/r/actions/runs/7/attempts/1",
            "repos/o/r/actions/runs/7/attempts/1/jobs?per_page=100"
        ]
    );
}

#[test]
fn a_foreign_checkout_read_carries_no_local_gates() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["init"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/Code/Repo.git",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
    }
    let probe = FakeGh::from_fixture("green_settled");
    let (_, payload, _) = status_payload(&probe, dir.path(), 42, None, "Owner/Repo", None, None);
    assert_eq!(payload.pointer("/verdict"), Some(&json!("green")));
    assert_eq!(payload.pointer("/ready"), Some(&json!(false)));
    assert_eq!(
        payload.pointer("/ready_blockers"),
        Some(&json!(["foreign_checkout"]))
    );
    assert!(payload
        .pointer("/merge_authority")
        .is_none_or(Value::is_null));
    assert!(payload
        .pointer("/merge_execution")
        .is_none_or(Value::is_null));
    assert_eq!(
        payload.pointer("/review_coverage/coverage"),
        Some(&json!("not_asked"))
    );
}

/// A PR that no optional reviewer reviewed has no thread of theirs, so the
/// GraphQL thread read never starts. One review by such a reviewer starts it.
#[test]
fn threads_are_read_only_when_an_optional_reviewer_reviewed() {
    let _env = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _bin = crate::distress::fno_bin_env_test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let threads = json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
        "pageInfo": {"hasNextPage": false, "endCursor": null},
        "nodes": [{"isResolved": false, "isOutdated": false, "comments": {"nodes": [
            {"author": {"login": "chatgpt-codex-connector"}}
        ]}}],
    }}}}});
    let stub = crate::write_exec_stub(
        dir.path(),
        "fno",
        &format!(
            "#!/bin/sh\necho read >> {}/reads\necho '{threads}'\n",
            dir.path().display()
        ),
    );
    let _fno = crate::claims::EnvVarGuard::set("FNO_BIN", stub.to_str().unwrap());
    let ask = |login: &str| {
        let mut gh = FakeGh::from_fixture("green_settled");
        gh.raw = json!({"review_pages": [[{"user": {"login": login}, "state": "COMMENTED"}]]});
        reviews::optional_reviews(&gh, dir.path(), 9, "o/r")
    };
    let out = ask("a-person");
    assert_eq!(out.pointer("/optional_reviews"), Some(&json!([])));
    assert_eq!(out.pointer("/optional_reviews_unresolved"), Some(&json!(0)));
    assert!(!dir.path().join("reads").exists(), "no thread to read");
    let out = ask("chatgpt-codex-connector[bot]");
    assert_eq!(out.pointer("/optional_reviews_unresolved"), Some(&json!(1)));
    let reads = std::fs::read_to_string(dir.path().join("reads")).unwrap();
    assert_eq!(reads.lines().count(), 1);
}
