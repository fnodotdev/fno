//! main's CI verdict: the workflow-run reduction the lead check-in renders,
//! the same token the merge gate (`authorized_merge`) reads behind a short
//! TTL row cache, and the red-run shape accessor both share.

use serde_json::{json, Value};
use std::path::Path;

/// Per-workflow verdict inputs: (name, newest run, newest completed run).
/// Row position is never trusted - the branch listing has served stale rows
/// first - `created_at` alone picks the newest of each. Made pub(crate) for
/// ci_front's per-sha verdict, so one fold answers both surfaces and two
/// folds never disagree.
pub(crate) fn fold_page<'a>(
    acc: &mut Vec<(&'a str, &'a Value, Option<&'a Value>)>,
    runs: impl Iterator<Item = &'a Value>,
) {
    for run in runs {
        let name = run.get("name").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let created = run.get("created_at").and_then(Value::as_str).unwrap_or("");
        let completed = run.get("status").and_then(Value::as_str) == Some("completed");
        match acc.iter_mut().find(|(seen, _, _)| *seen == name) {
            None => acc.push((name, run, completed.then_some(run))),
            Some((_, newest, newest_completed)) => {
                if created
                    > newest
                        .get("created_at")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                {
                    *newest = run;
                }
                if completed {
                    let is_newest = match *newest_completed {
                        Some(c) => {
                            created > c.get("created_at").and_then(Value::as_str).unwrap_or("")
                        }
                        None => true,
                    };
                    if is_newest {
                        *newest_completed = Some(run);
                    }
                }
            }
        }
    }
}

/// How far back the check-in reports an old-commit failure: past this the
/// failure is archaeology, not a live signal, and the un-paginated branch
/// page would bury it anyway.
const STALE_REPORT_WINDOW_DAYS: i64 = 14;

/// One verdict token for the check-in line, from the workflow-run history on
/// main, judged at the branch head only: the verdict reduces rows whose
/// head sha equals `head_sha` - `at_sha` carries those push runs, and the
/// branch page is filtered to the head and to push-event rows to SEED which
/// workflows join the verdict at all: a schedule-event nightly release with
/// no push row of its own never reads main red while the head's push CI is
/// green. Once a workflow is seeded, a later completed run of that SAME
/// workflow at the SAME head sha supersedes an earlier push run regardless
/// of its own trigger: a concurrency group shared across triggers
/// can cancel the push run in favor of, say, a schedule run of the identical
/// workflow and sha, and the cancelled run must not outlive that newer
/// completion. A run on an OLDER commit never sets the verdict, however
/// fresh the workflow: a release run that failed or was cancelled days ago
/// on an old sha must not read main red while the head is clean. Such
/// failures ride the token's `stale` list instead (a cancelled older run is
/// a superseded one and rides nowhere) and the check-in names
/// each on its own line with its age. A stale failure a newer completed run
/// of the same `workflow_id` answered is resolved, not live, and rides
/// nowhere too: an older red outlived by a newer pass is history. While the
/// head's own run is still in flight the verdict reads pending and the
/// NEWEST stale failure promotes onto the verdict line (`pending (cli-ci at
/// <sha>)`) instead of riding the stale list - the previous head's red is
/// the live signal while the head is unverified; with no head rows at all
/// nothing promotes. When nothing promotes either, the pending verdict
/// names the newest settled run on main (`pending (last settled: green
/// cli-ci at <sha>, <1h old)`) so a coalescing burst reads as a queue with
/// a known floor rather than an open wedge; a cancel is no verdict and
/// never answers. Per workflow with head rows the
/// newest COMPLETED run decides - red on fail only, naming the
/// workflow and the sha it ran on. A cancelled head run measures nothing
/// and reads pending, whatever its successors: a job killed by its own
/// timeout, a hand cancel and a concurrency supersede all stamp
/// `cancelled`, and on a fixed head sha only a rerun re-tests the head, so
/// a red read on a cancelled run held every merge for the length of a
/// rerun nobody ran. A workflow whose newest head run is
/// still in flight reads pending; no head rows at all reads pending, never
/// green. The stale list reports within a bounded window (`now` minus
/// [`STALE_REPORT_WINDOW_DAYS`]): the branch page is one un-paginated read,
/// so an unbounded stale list would silently expire at the 100-row page
/// bound instead of at a named age.
fn main_ci_token_from_pages<'a>(
    head_sha: &str,
    at_sha: &'a [Value],
    on_main: &'a [Value],
    now: chrono::DateTime<chrono::Utc>,
) -> Value {
    let at_head = |run: &Value| run.get("head_sha").and_then(Value::as_str) == Some(head_sha);
    // The verdict is main's push CI at the head. A schedule-event nightly
    // release failing at the head is a release-engineering concern, never
    // main red while the head's push CI is green; only rows the API lists as
    // push events seed a workflow into the verdict.
    let is_push = |run: &Value| run.get("event").and_then(Value::as_str) == Some("push");
    let mut head: Vec<(&'a str, &'a Value, Option<&'a Value>)> = Vec::new();
    fold_page(&mut head, at_sha.iter());
    fold_page(
        &mut head,
        on_main.iter().filter(|run| at_head(run) && is_push(run)),
    );
    // A later same-sha completed run of an ALREADY-seeded workflow supersedes
    // an earlier push run's CANCELLED conclusion, from any trigger: a
    // concurrency group shared across triggers can cancel the push run in
    // favor of, say, a schedule run of the identical workflow and sha, and
    // the cancelled run must not outlive a newer completion of that same
    // workflow. Only a cancel is superseded: a schedule or dispatch run also
    // runs the trigger-gated jobs push skips, so its verdict is about a
    // different job set and never replaces a push run that reached its own.
    // Only `newest_completed` moves here, never the `newest`
    // pointer the in-flight check below reads - so an in-flight nightly of a
    // workflow that already finished its push run never holds the verdict
    // pending, and a workflow with no push row at the head (a pure-schedule
    // release) never joins the verdict through this pass. Matched by the
    // run's stable `workflow_id`, never the display `name` alone: two
    // different workflow files can share a `name`, and a completed run of
    // one must never supersede the other's seeded push run.
    for run in on_main.iter().filter(|run| at_head(run) && !is_push(run)) {
        let name = run.get("name").and_then(Value::as_str).unwrap_or("");
        if name.is_empty() || run.get("status").and_then(Value::as_str) != Some("completed") {
            continue;
        }
        let Some((_, newest, newest_completed)) =
            head.iter_mut().find(|(seen, _, _)| *seen == name)
        else {
            continue;
        };
        let wf_id = run.get("workflow_id").and_then(Value::as_u64);
        if wf_id.is_none() || wf_id != newest.get("workflow_id").and_then(Value::as_u64) {
            continue;
        }
        let created = run.get("created_at").and_then(Value::as_str).unwrap_or("");
        let is_newer = match *newest_completed {
            Some(c) => created > c.get("created_at").and_then(Value::as_str).unwrap_or(""),
            None => true,
        };
        // A non-push completion replaces the incumbent when the incumbent
        // cannot answer for its own job set (a CANCELLED run, or another
        // non-push run settling newest-wins among themselves), or when the
        // incumbent is a failure a newer run answers: a non-push variant
        // of a workflow runs the push job set plus the trigger-gated
        // extras, so its pass proves the push set, while its failure
        // proves nothing about the push set and never overwrites a push
        // pass - a schedule-only job failing must not hold merges while
        // head push CI is green. A non-push cancel is no verdict, so it
        // answers nothing; with no completed push run yet, the workflow
        // stays pending until the push run lands a verdict.
        let incumbent_replaceable = newest_completed.as_ref().is_some_and(|c| {
            crate::pr_push::rest_bucket(c) == "cancel"
                || c.get("event").and_then(Value::as_str) != Some("push")
                || (crate::pr_push::rest_bucket(c) == "fail"
                    && crate::pr_push::rest_bucket(run) == "pass")
        });
        if is_newer && incumbent_replaceable {
            *newest_completed = Some(run);
        }
    }
    // A cancelled run on an older commit is not a failure: main's
    // concurrency group cancels the pending run a newer push replaces. Those
    // rows never join the older fold, so the newest run that reached a
    // verdict decides each workflow's stale entry.
    let mut older: Vec<(&'a str, &'a Value, Option<&'a Value>)> = Vec::new();
    fold_page(
        &mut older,
        on_main
            .iter()
            .filter(|run| !at_head(run) && crate::pr_push::rest_bucket(run) != "cancel"),
    );
    let window_start = now - chrono::Duration::days(STALE_REPORT_WINDOW_DAYS);
    // A stale failure a newer completed run of the same workflow answered is
    // resolved, not live: an older red outlived by a newer pass is history
    // the check-in must not keep printing. Matched by the stable
    // `workflow_id` like the supersede passes above, never the display
    // `name` alone, and fail-closed - a row pair the API gives no id for
    // never de-stales.
    let resolved_by_newer_pass = |run: &Value| {
        let (Some(wf_id), Some(created)) = (
            run.get("workflow_id").and_then(Value::as_u64),
            run.get("created_at").and_then(Value::as_str),
        ) else {
            return false;
        };
        at_sha.iter().chain(on_main.iter()).any(|other| {
            crate::pr_push::rest_bucket(other) == "pass"
                && other.get("workflow_id").and_then(Value::as_u64) == Some(wf_id)
                && other
                    .get("created_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    > created
        })
    };
    let mut stale: Vec<Value> = older
        .iter()
        .filter_map(|(_, _, completed)| *completed)
        .filter(|run| crate::pr_push::rest_bucket(run) == "fail")
        .filter(|run| !resolved_by_newer_pass(run))
        .filter(|run| {
            run.get("created_at")
                .and_then(Value::as_str)
                .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
                .map(|ts| ts.with_timezone(&chrono::Utc) >= window_start)
                .unwrap_or(true)
        })
        .map(|run| {
            json!({
                "workflow": run.get("name").and_then(Value::as_str).unwrap_or("unknown"),
                "sha": run.get("head_sha").and_then(Value::as_str).unwrap_or("unknown"),
                "created_at": run.get("created_at").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    // A cancel is never a verdict, only a fail is: a timed-out, hand- or
    // concurrency-cancelled head run measures nothing, and on a fixed head
    // sha nothing re-runs it but a rerun, so reading it red would hold every
    // merge until a human reruns by hand (specimen 2026-11-11: four CodeQL
    // runs on main died at their own 30-minute job timeout, GitHub stamped
    // the jobs "cancelled", and every merge held on main_red). The
    // unmeasured shape reads pending, and the pending fallback below names
    // the newest settled run as the floor. A workflow still awaiting its
    // rerun stays pending through the inflight check: the successor run is
    // the fold's newest for that workflow.
    let red = head
        .iter()
        .filter_map(|(_, _, completed)| *completed)
        .filter(|run| crate::pr_push::rest_bucket(run) == "fail")
        .max_by_key(|run| run.get("created_at").and_then(Value::as_str).unwrap_or(""));
    let inflight = head
        .iter()
        .any(|(_, newest, _)| newest.get("status").and_then(Value::as_str) != Some("completed"));
    let cancelled_unmeasured = head
        .iter()
        .filter_map(|(_, _, completed)| *completed)
        .any(|run| crate::pr_push::rest_bucket(run) == "cancel");
    let mut token = match red {
        Some(run) => json!({
            "verdict": "red",
            "workflow": run.get("name").and_then(Value::as_str).unwrap_or("unknown"),
            "sha": run.get("head_sha").and_then(Value::as_str).unwrap_or("unknown"),
        }),
        None => {
            let green = !head.is_empty() && !inflight && !cancelled_unmeasured;
            let mut token = json!({ "verdict": if green { "green" } else { "pending" } });
            if green {
                let mut names: Vec<&str> = head
                    .iter()
                    .filter_map(|(_, _, completed)| *completed)
                    .filter(|run| crate::pr_push::rest_bucket(run) == "pass")
                    .filter_map(|run| run.pointer("/name").and_then(Value::as_str))
                    .collect();
                names.sort_unstable();
                names.dedup();
                token
                    .as_object_mut()
                    .expect("token is built as an object")
                    .insert("workflows".into(), json!(names));
            }
            token
        }
    };
    // While the head's own run is still in flight the newest stale failure
    // is the live signal, not archaeology: promote it onto the verdict line
    // (`pending (cli-ci at 40bde08)`) and leave the rest to the stale list.
    // A red verdict never promotes - it already names its run - and main
    // with no head rows at all keeps its stale list, since nothing is in
    // flight to read the promotion against.
    if red.is_none() && inflight && !stale.is_empty() {
        let newest = stale
            .iter()
            .enumerate()
            .max_by_key(|(_, run)| run.get("created_at").and_then(Value::as_str).unwrap_or(""))
            .map(|(idx, _)| idx)
            .expect("stale is non-empty");
        let run = stale.swap_remove(newest);
        let fields = token.as_object_mut().expect("token is built as an object");
        if let Some(workflow) = run.get("workflow") {
            fields.insert("workflow".into(), workflow.clone());
        }
        if let Some(sha) = run.get("sha") {
            fields.insert("sha".into(), sha.clone());
        }
        // The promoted sha is the previous head. Name the head still in
        // flight beside it, or the line reads as main idle on an old commit.
        fields.insert("in_flight".into(), json!(head_sha));
    }
    // A pending verdict with nothing promoted names the newest settled run:
    // once a red is resolved by a newer pass the line would read bare
    // `pending` for the length of the next coalescing burst, with nothing
    // saying main was green an hour ago. A cancel is no verdict and never
    // answers, and the promotion above owns the line when a live red rides
    // it, so this only fires on the bare word.
    if token.get("verdict").and_then(Value::as_str) == Some("pending")
        && token.get("workflow").is_none()
    {
        let settled = at_sha
            .iter()
            .chain(on_main.iter())
            .filter(|run| matches!(crate::pr_push::rest_bucket(run), "pass" | "fail"))
            .max_by_key(|run| run.get("created_at").and_then(Value::as_str).unwrap_or(""));
        if let Some(run) = settled {
            let created = run.get("created_at").and_then(Value::as_str).unwrap_or("");
            token
                .as_object_mut()
                .expect("token is built as an object")
                .insert(
                    "last_settled".into(),
                    json!({
                        "workflow": run.get("name").and_then(Value::as_str).unwrap_or("unknown"),
                        "sha": run.get("head_sha").and_then(Value::as_str).unwrap_or("unknown"),
                        "verdict": if crate::pr_push::rest_bucket(run) == "pass" {
                            "green"
                        } else {
                            "red"
                        },
                        "created_at": created,
                        "age": age_word(created, now),
                    }),
                );
        }
    }
    if !stale.is_empty() {
        token
            .as_object_mut()
            .expect("token is built as an object")
            .insert("stale".into(), Value::Array(stale));
    }
    token
}

/// The `main ci:` line body: a red verdict names the workflow and sha, a
/// pending verdict names them too when the previous head's red promotes
/// onto it, a pending verdict with nothing promoted names the newest
/// settled run with its verdict, workflow, sha and age, a plain verdict is
/// the word alone, and legacy cached string tokens pass through untouched.
pub(crate) fn main_ci_render(v: Option<&Value>) -> String {
    match v {
        Some(Value::Object(o)) => {
            let field = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("unknown");
            let base = match o.get("last_settled") {
                Some(s) => {
                    let sf = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("unknown");
                    format!(
                        "{} (last settled: {} {} at {}, {})",
                        field("verdict"),
                        sf("verdict"),
                        sf("workflow"),
                        sf("sha"),
                        sf("age")
                    )
                }
                None if o.contains_key("missing") => {
                    let list = |k: &str| {
                        o.get(k)
                            .and_then(Value::as_array)
                            .map(|rows| {
                                rows.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default()
                    };
                    format!(
                        "{} (no run at head: {}; passed: {})",
                        field("verdict"),
                        list("missing"),
                        list("workflows")
                    )
                }
                None => match o.get("workflow") {
                    Some(_) if o.contains_key("in_flight") => format!(
                        "{} ({} at {}; head {} in flight)",
                        field("verdict"),
                        field("workflow"),
                        field("sha"),
                        field("in_flight").chars().take(7).collect::<String>()
                    ),
                    Some(_) => format!(
                        "{} ({} at {})",
                        field("verdict"),
                        field("workflow"),
                        field("sha")
                    ),
                    None => {
                        // A green line names its evidence set, so the check-in
                        // never offers a bare green word with nothing behind it.
                        let rows = v
                            .and_then(|t| t.pointer("/workflows"))
                            .and_then(Value::as_array);
                        let list = rows.and_then(|rows| {
                            (!rows.is_empty()).then(|| {
                                rows.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                        });
                        match list {
                            Some(list) => format!("{} ({})", field("verdict"), list),
                            None => field("verdict").to_string(),
                        }
                    }
                },
            };
            match o.get("platform_incident") {
                Some(incidents) => {
                    format!("{base} {}", crate::gh_incident::incident_line(incidents))
                }
                None => base,
            }
        }
        other => crate::lead_checkin::dash(other),
    }
}

/// The age word shared by the stale lines and the last-settled field: hours
/// under two days, days at and past it, and a named shape when the row
/// carries no readable stamp.
fn age_word(created_at: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    chrono::DateTime::parse_from_rfc3339(created_at)
        .map(|ts| {
            let hours = (now - ts.with_timezone(&chrono::Utc)).num_hours();
            if hours >= 48 {
                format!("{}d old", hours / 24)
            } else if hours >= 1 {
                format!("{}h old", hours)
            } else {
                "<1h old".to_string()
            }
        })
        .unwrap_or_else(|_| "age unknown".to_string())
}

/// The check-in's stale-failure lines: one per old-commit failure the token
/// carries, each naming the workflow, the sha and the run's age. Legacy
/// string tokens and tokens without a stale list emit nothing.
pub(crate) fn main_ci_stale_lines(
    v: Option<&Value>,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<String> {
    let Some(stale) = v.and_then(|t| t.get("stale")).and_then(Value::as_array) else {
        return Vec::new();
    };
    stale
        .iter()
        .map(|run| {
            let field = |k: &str| run.get(k).and_then(Value::as_str).unwrap_or("unknown");
            let age = age_word(field("created_at"), now);
            format!(
                "main ci stale: {} at {} ({})",
                field("workflow"),
                field("sha"),
                age
            )
        })
        .collect()
}

pub(crate) fn r_main_ci() -> Result<Value, String> {
    // The check-in beat repeats every few minutes, so it reads the same
    // TTL'd row the merge gate reads: a per-beat live walk pays the runs
    // listing twice per beat (page 1, then page 2 whenever the stale
    // window is not yet covered) for a verdict that moves slowly.
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    main_ci_reading_cached(&cwd)
}

/// The live reading for any cwd: the lead check-in renders it per beat, and
/// the merge gate reads it behind the TTL cache below.
pub(crate) fn main_ci_reading(cwd: &Path) -> Result<Value, String> {
    // Judge at main's current head: the verdict reduces only rows whose head
    // sha equals the branch head, so the head's own push runs are read
    // directly, the branch page contributes its head-sha push-event rows
    // only, and its older rows only ever feed the stale
    // list, never the verdict.
    let head_raw = crate::pr_push::gh_api("gh", &cwd, "repos/{owner}/{repo}/branches/main", &[])
        .map_err(|error| {
            format!(
                "gh api failed: {}",
                crate::lead_checkin::gh_error_cause(&error)
            )
        })?;
    let head_sha = serde_json::from_str::<Value>(&head_raw)
        .ok()
        .and_then(|page| {
            page.pointer("/commit/sha")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|sha| !sha.is_empty())
        .ok_or_else(|| "gh api branches/main returned no head sha".to_string())?;
    // One un-paginated page per read: the listings grow with the repo's age,
    // and a paginated read would walk the whole history on every beat. The
    // branch page's head-sha rows join the verdict fold; its older rows feed
    // the stale list only.
    let read_runs = |query: &str| -> Result<Vec<Value>, String> {
        let raw = crate::pr_push::gh_api("gh", &cwd, query, &[]).map_err(|error| {
            format!(
                "gh api failed: {}",
                crate::lead_checkin::gh_error_cause(&error)
            )
        })?;
        let runs = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|page| page.get("workflow_runs").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        Ok(runs)
    };
    // The verdict only needs the head rows, but the stale report owes the
    // whole window: when the newest 100 rows end inside it, a burst has
    // pushed in-window failures onto page 2. One extra page, and no more -
    // a burst past two pages outruns the stale report, never the verdict.
    // A busy main needs page 2 on every read and each page takes over a
    // second, so both are asked for at once. A run that starts between the
    // two can hide one row at the seam from the report until the next read.
    let window_start = chrono::Utc::now() - chrono::Duration::days(STALE_REPORT_WINDOW_DAYS);
    let read_main = || {
        let (first, second) = std::thread::scope(|scope| {
            let second = scope.spawn(crate::runtime::arm_pass::inherit_work(|| {
                read_runs("repos/{owner}/{repo}/actions/runs?branch=main&per_page=100&page=2")
            }));
            let first = read_runs("repos/{owner}/{repo}/actions/runs?branch=main&per_page=100");
            let second = second
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            (first, second)
        });
        let mut on_main = match first {
            Ok(runs) => runs,
            Err(error) => return Err(error),
        };
        let covers_window = on_main
            .iter()
            .filter_map(|run| {
                run.get("created_at")
                    .and_then(Value::as_str)
                    .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
            })
            .min()
            .map(|oldest| oldest.with_timezone(&chrono::Utc) <= window_start)
            .unwrap_or(true);
        if covers_window {
            return Ok(on_main);
        }
        second.map(|more| {
            on_main.extend(more);
            on_main
        })
    };
    // GitHub can take tens of seconds on one listing, so the head's rows and
    // the branch pages are read side by side.
    let (at_sha, on_main) = std::thread::scope(|scope| {
        let on_main = scope.spawn(crate::runtime::arm_pass::inherit_work(read_main));
        let at_sha = read_runs(&format!(
            "repos/{{owner}}/{{repo}}/actions/runs?head_sha={head_sha}&event=push&per_page=100"
        ));
        let on_main = on_main
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (at_sha, on_main)
    });
    let (at_sha, on_main) = (at_sha?, on_main?);
    let mut token = main_ci_token_from_pages(&head_sha, &at_sha, &on_main, chrono::Utc::now());
    if let Some(root) = crate::paths::canonical_repo_root(cwd) {
        let ran: Vec<&str> = at_sha
            .iter()
            .filter(|run| matches!(crate::pr_push::rest_bucket(run), "pass" | "skipping"))
            .filter_map(|run| run["name"].as_str())
            .collect();
        // The files come from the local checkout, which can sit on a branch
        // that adds a workflow main has never run; only a workflow main's
        // own run page has seen can be owed at its head.
        let expected: Vec<String> = expected_workflows(&root.join(".github/workflows"))
            .into_iter()
            .filter(|name| on_main.iter().any(|run| run["name"].as_str() == Some(name)))
            .collect();
        require_expected(&mut token, &expected, &ran);
    }
    // Best effort: a store fault must never fail the CI read it rides on.
    if let Some(repo) = crate::finalize::slug_from_git_remote(cwd) {
        let _ = crate::main_ci_transition::record(
            &crate::paths_cli::global_events_json(cwd),
            &repo,
            &head_sha,
            &token,
        );
    }
    Ok(token)
}

/// The fields of a workflow file the expected set reads.
#[derive(serde::Deserialize)]
struct WorkflowFile {
    name: Option<String>,
    // YAML 1.1 readers turn a bare `on` key into `true`; serde_yaml_ng keeps
    // it a string, and the alias covers a file that quotes it either way.
    #[serde(alias = "true")]
    on: Option<Trigger>,
}

/// `on:` as one event, a list of events, or a map of event to its filters.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Trigger {
    One(String),
    Many(Vec<String>),
    Map(std::collections::BTreeMap<String, serde_yaml_ng::Value>),
}

/// The push filters that decide whether a push to main runs the workflow.
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
struct PushSpec {
    branches: Option<Vec<String>>,
    branches_ignore: Option<serde_yaml_ng::Value>,
    tags: Option<serde_yaml_ng::Value>,
    paths: Option<serde_yaml_ng::Value>,
    paths_ignore: Option<serde_yaml_ng::Value>,
}

/// The workflows every push to main runs: `on.push` reaches main (its
/// `branches` names main, or it names neither branches nor tags) and no
/// `paths`/`paths-ignore` filter can skip it. A path-filtered workflow is
/// expected only when it ran, so it never joins this set. The name is the
/// workflow's `name:`, or its file path when it has none, as Actions shows
/// it. An unreadable file or directory adds nothing.
pub(crate) fn expected_workflows(dir: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("yml" | "yaml")))
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let file: WorkflowFile = serde_yaml_ng::from_str(&text).ok()?;
            let push = match file.on? {
                Trigger::One(event) if event == "push" => PushSpec::default(),
                Trigger::Many(events) if events.iter().any(|e| e == "push") => PushSpec::default(),
                Trigger::Map(mut events) => {
                    serde_yaml_ng::from_value::<Option<PushSpec>>(events.remove("push")?)
                        .ok()?
                        .unwrap_or_default()
                }
                _ => return None,
            };
            if push.paths.is_some() || push.paths_ignore.is_some() || push.branches_ignore.is_some()
            {
                return None;
            }
            let reaches_main = match &push.branches {
                Some(branches) => branches.iter().any(|b| b == "main"),
                None => push.tags.is_none(),
            };
            if !reaches_main {
                return None;
            }
            Some(file.name.unwrap_or_else(|| {
                format!(
                    ".github/workflows/{}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )
            }))
        })
        .collect();
    names.sort_unstable();
    names
}

/// A green verdict holds only when every expected workflow settled at the
/// head: one with no completed run there has measured nothing, so the
/// verdict reads pending and `missing` names it. `ran` names the head's
/// completed runs that passed or skipped every job (a job-level `if:` that
/// skips on main is the workflow's own answer). Red and pending tokens stay
/// as they are.
pub(crate) fn require_expected(token: &mut Value, expected: &[String], ran: &[&str]) {
    if token["verdict"].as_str() != Some("green") {
        return;
    }
    let missing: Vec<&String> = expected
        .iter()
        .filter(|name| !ran.contains(&name.as_str()))
        .collect();
    if missing.is_empty() {
        return;
    }
    let fields = token.as_object_mut().expect("token is built as an object");
    fields.insert("verdict".into(), json!("pending"));
    fields.insert("missing".into(), json!(missing));
}

/// The one red run a main-ci token names, as (workflow, head sha). The word
/// tokens (`green`, `pending`) and any other shape are not red: a pending
/// main is not red. Lives beside the token's producer so the shape is read
/// in one module.
pub(crate) fn main_ci_red_run(token: &Value) -> Option<(String, String)> {
    if token.get("verdict").and_then(Value::as_str) != Some("red") {
        return None;
    }
    let field = |k: &str| token.get(k).and_then(Value::as_str).unwrap_or("unknown");
    Some((field("workflow").to_string(), field("sha").to_string()))
}

/// How long a cached main verdict answers before the live read runs again.
const MAIN_CI_CACHE_TTL_S: u64 = 60;

/// [`main_ci_reading`] behind the gh-facts row store, TTL'd: the merge gate
/// and the preview walk read main's verdict on every pass (every status
/// receipt included), far more often than the verdict changes. A stale,
/// missing or corrupt row falls through to the live read, which stays the
/// truth; a failed live read is an `Err`, never a manufactured red.
pub(crate) fn main_ci_reading_cached(cwd: &Path) -> Result<Value, String> {
    let root = crate::gh_cache::rows_root(cwd);
    let slug = crate::finalize::slug_from_git_remote(cwd);
    let (Some(root), Some(slug)) = (root, slug) else {
        return main_ci_reading(cwd);
    };
    let held = || {
        let row = crate::gh_cache::read_row(
            &root,
            "main-ci",
            &slug,
            None,
            Some(MAIN_CI_CACHE_TTL_S),
            crate::gh_cache::now_secs(),
        );
        row.pointer("/row/token").cloned()
    };
    if let Some(token) = held() {
        return Ok(token);
    }
    let _one = crate::gate_probes::one_reader(&format!("main-ci {slug}"));
    if let Some(token) = held() {
        return Ok(token);
    }
    let token = main_ci_reading(cwd)?;
    // The token rides an object row because the row store only holds
    // objects; the bare `green`/`pending` words must cache too, or the
    // common case pays the live read on every pass.
    crate::gh_cache::write_row(
        &root,
        "main-ci",
        &slug,
        None,
        &json!({ "token": token.clone() }),
    );
    Ok(token)
}

/// The `fno do pr status main` receipt for one reading: a JSON line in the
/// PR status shape and its exit code, 0 green, 1 red, 2 pending, 3 unknown,
/// 4 read failed. A watch on main arms this, never a newest-run listing: the
/// newest row is one workflow, and a red sibling hides behind its pass.
fn status_main_receipt(reading: Result<Value, String>) -> (Value, i32) {
    match reading {
        Ok(token) => {
            let verdict = token
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let code = match verdict.as_str() {
                "green" => 0,
                "red" => 1,
                "pending" => 2,
                _ => 3,
            };
            let line = main_ci_render(Some(&token));
            (
                json!({"pr": "main", "verdict": verdict, "green": code == 0, "main_ci": line}),
                code,
            )
        }
        Err(reason) => (
            json!({"pr": "main", "verdict": "error", "green": false, "reason": reason}),
            4,
        ),
    }
}

/// `fno do pr status main`: main's head verdict across every workflow, the
/// same reduction the check-in's `main ci:` line and the merge gate read.
/// `refresh` skips the 60s row cache for one live read.
pub(crate) fn run_status_main(cwd: &Path, refresh: bool) -> i32 {
    let reading = if refresh {
        main_ci_reading(cwd)
    } else {
        main_ci_reading_cached(cwd)
    };
    let (receipt, code) = status_main_receipt(reading);
    println!("{receipt}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected set comes from the workflow files: push-to-main with no
    /// path filter joins it; a path-filtered, tag-only or PR-only one never
    /// does. A green token missing one reads pending and names it; a token
    /// with every expected workflow passed stays green and lists them.
    #[test]
    fn green_needs_every_expected_workflow_at_head() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
        write(
            "a.yml",
            "name: guards\non:\n  push:\n    branches: [main]\n",
        );
        write(
            "b.yml",
            "name: rust-ci\non:\n  push:\n    branches: [main]\n  pull_request:\n",
        );
        write("c.yml", "name: CodeQL\non: [push]\n");
        write(
            "d.yml",
            "name: docs\non:\n  push:\n    branches: [main]\n    paths: [docs/**]\n",
        );
        write("e.yml", "name: release\non:\n  push:\n    tags: ['v*']\n");
        write("f.yml", "name: pr-only\non:\n  pull_request:\n");
        let expected = expected_workflows(dir.path());
        assert_eq!(expected, ["CodeQL", "guards", "rust-ci"]);

        let mut token = json!({"verdict": "green", "workflows": ["guards", "rust-ci"]});
        require_expected(&mut token, &expected, &["guards", "rust-ci"]);
        assert_eq!(token.pointer("/verdict"), Some(&json!("pending")));
        assert_eq!(token.pointer("/missing"), Some(&json!(["CodeQL"])));
        let line = main_ci_render(Some(&token));
        assert!(line.contains("no run at head: CodeQL"), "{line}");

        let mut token = json!({"verdict": "green", "workflows": ["CodeQL", "guards", "rust-ci"]});
        require_expected(&mut token, &expected, &["CodeQL", "guards", "rust-ci"]);
        assert_eq!(token.pointer("/verdict"), Some(&json!("green")));
        assert_eq!(
            main_ci_render(Some(&token)),
            "green (CodeQL, guards, rust-ci)"
        );
    }

    /// The workflow-run rows an `/actions/runs` page carries, in the fields
    /// the reducer reads; row order is free.
    fn wf_run(name: &str, sha: &str, status: &str, conclusion: &str, created: &str) -> Value {
        wf_run_event(name, sha, status, conclusion, created, "push")
    }

    /// The same row with an explicit trigger event: push rows set the
    /// verdict, anything else (the nightly's `schedule`) never does.
    fn wf_run_event(
        name: &str,
        sha: &str,
        status: &str,
        conclusion: &str,
        created: &str,
        event: &str,
    ) -> Value {
        serde_json::json!({
            "name": name, "head_sha": sha, "status": status,
            "conclusion": conclusion, "created_at": created, "event": event,
        })
    }

    /// The same row with an explicit `workflow_id`: the stable id a
    /// non-push row must match before it can supersede an already-seeded
    /// workflow's newest completed run - two different workflow files can
    /// share a display `name`, so the id is what tells them apart.
    fn wf_run_with_id(
        name: &str,
        sha: &str,
        status: &str,
        conclusion: &str,
        created: &str,
        event: &str,
        workflow_id: u64,
    ) -> Value {
        let mut run = wf_run_event(name, sha, status, conclusion, created, event);
        run.as_object_mut()
            .expect("wf_run_event builds an object")
            .insert("workflow_id".into(), serde_json::json!(workflow_id));
        run
    }

    /// The reducer at the tests' fixed clock, 2026-09-30T12:00:00Z, so the
    /// stale window's boundary never drifts under a hardcoded date.
    fn token_at(head_sha: &str, at_sha: &[Value], on_main: &[Value]) -> Value {
        main_ci_token_from_pages(
            head_sha,
            at_sha,
            on_main,
            chrono::DateTime::parse_from_rfc3339("2026-09-30T12:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc),
        )
    }

    /// The filed bug's shape: the branch page led with a stale green from
    /// five days before the head while the newer cli-ci run had failed.
    /// Row position is never trusted, so the stale-first page still reads
    /// red; the position-trusting reader read green here.
    #[test]
    fn main_ci_reads_red_when_the_branch_page_leads_with_a_stale_green() {
        let on_main = vec![
            wf_run(
                "cli-ci",
                "stale",
                "completed",
                "success",
                "2026-09-23T05:52:00Z",
            ),
            wf_run(
                "guards",
                "stale",
                "completed",
                "success",
                "2026-09-23T05:52:00Z",
            ),
            wf_run(
                "cli-ci",
                "fresh",
                "completed",
                "failure",
                "2026-09-28T07:30:00Z",
            ),
        ];
        assert_eq!(
            token_at("fresh", &[], &on_main),
            serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "fresh"})
        );
    }

    /// The filed slow-e2e bug: cli-ci's push run at the head was
    /// green, then its schedule run at the same sha went red on a job the
    /// push event skips (`slow-e2e` runs only on schedule or dispatch). The
    /// schedule completion superseded the green and main read red, holding
    /// every merge while head push CI was green. A non-push completion
    /// replaces only a cancelled push run, so the verdict stays green here.
    #[test]
    fn a_schedule_failure_of_a_seeded_workflow_never_overwrites_a_push_green() {
        let at_sha = vec![wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "success",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        )];
        let on_main = vec![
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "success",
                "2026-10-31T08:00:00Z",
                "push",
                42,
            ),
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "failure",
                "2026-10-31T09:21:00Z",
                "schedule",
                42,
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &on_main),
            serde_json::json!({"verdict": "green", "workflows": ["cli-ci"]})
        );
    }

    /// The evidence contract: a green verdict names every workflow whose
    /// completed head run passed, sorted, so a green claim can be checked
    /// against the workflows at the head instead of trusted.
    #[test]
    fn a_green_verdict_names_the_workflows_that_passed() {
        let at_sha = vec![
            wf_run(
                "cli-ci",
                "head",
                "completed",
                "success",
                "2026-10-31T08:00:00Z",
            ),
            wf_run(
                "rust-ci",
                "head",
                "completed",
                "success",
                "2026-10-31T08:01:00Z",
            ),
            wf_run(
                "docs-ci",
                "head",
                "completed",
                "success",
                "2026-10-31T08:02:00Z",
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &[]),
            serde_json::json!({"verdict": "green", "workflows": ["cli-ci", "docs-ci", "rust-ci"]})
        );
    }

    /// A promoted previous-head red names the head still in flight, so the
    /// lead sees main moved to a new commit. The red line keeps its shape.
    #[test]
    fn a_promoted_pending_line_names_the_head_in_flight() {
        let promoted = serde_json::json!({
            "verdict": "pending", "workflow": "cli-ci", "sha": "a3a0f06c2c",
            "in_flight": "6782f71106",
        });
        assert_eq!(
            main_ci_render(Some(&promoted)),
            "pending (cli-ci at a3a0f06c2c; head 6782f71 in flight)".to_string()
        );
        let red = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
        assert_eq!(main_ci_render(Some(&red)), "red (cli-ci at a1)".to_string());
    }

    /// The render carries the evidence set on the green line.
    #[test]
    fn the_green_line_renders_its_workflow_evidence() {
        let line = main_ci_render(Some(&serde_json::json!({
            "verdict": "green",
            "workflows": ["cli-ci", "rust-ci"],
        })));
        assert_eq!(line, "green (cli-ci, rust-ci)");
    }

    /// The pending-rerun case: cli-ci's newest completed run at the head is
    /// a cancel and its newer rerun on the same sha is still queued. The
    /// cancel is no verdict on its own and the queued rerun holds the
    /// verdict pending besides - never red on the cancelled predecessor.
    #[test]
    fn a_cancelled_run_with_a_pending_rerun_on_the_same_sha_reads_pending() {
        let at_sha = vec![
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "cancelled",
                "2026-10-18T13:00:00Z",
                "push",
                42,
            ),
            wf_run_with_id(
                "cli-ci",
                "head",
                "queued",
                "",
                "2026-10-18T14:00:00Z",
                "push",
                42,
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &[]),
            serde_json::json!({"verdict": "pending"})
        );
    }

    /// The filed reverse case (2026-11-10): cli-ci's push run failed at
    /// 16:51, its schedule run at the same sha passed at 17:06, and main
    /// still read red off the older run. A newer pass answers an older
    /// failure of the same workflow at the same sha regardless of trigger.
    #[test]
    fn a_newer_schedule_pass_answers_a_push_failure_at_the_same_sha() {
        let at_sha = vec![wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "failure",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        )];
        let on_main = vec![
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "failure",
                "2026-10-31T08:00:00Z",
                "push",
                42,
            ),
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "success",
                "2026-10-31T08:15:00Z",
                "schedule",
                42,
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &on_main),
            serde_json::json!({"verdict": "green", "workflows": ["cli-ci"]})
        );
    }

    /// The timeout specimen 2026-11-11: CodeQL's rust leg died at its own
    /// 30-minute job timeout, GitHub stamped the job "cancelled", and the
    /// run read cancelled at a head nothing re-tests. A cancelled head run
    /// is unmeasured, never red and never green: the verdict reads pending
    /// and names the newest settled run as the floor, and the merge gate's
    /// accessor reads no red.
    #[test]
    fn a_cancelled_head_run_is_unmeasured_and_falls_back_to_the_newest_settled() {
        let at_sha = vec![
            wf_run(
                "CodeQL",
                "head",
                "completed",
                "cancelled",
                "2026-09-30T10:30:00Z",
            ),
            wf_run(
                "guards",
                "head",
                "completed",
                "success",
                "2026-09-30T10:31:00Z",
            ),
        ];
        let on_main = vec![wf_run(
            "CodeQL",
            "prev",
            "completed",
            "success",
            "2026-09-30T10:00:00Z",
        )];
        let token = token_at("head", &at_sha, &on_main);
        // The floor is the newest settled run, here the green sibling at the
        // head itself (10:31), not the older sha's green (10:00).
        assert_eq!(
            token,
            serde_json::json!({
                "verdict": "pending",
                "last_settled": {
                    "verdict": "green", "workflow": "guards", "sha": "head",
                    "created_at": "2026-09-30T10:31:00Z", "age": "1h old",
                },
            })
        );
        assert_eq!(main_ci_red_run(&token), None);
    }

    /// The guard direction: a non-push cancel is no verdict, so it never
    /// answers a push failure. The verdict stays red on the push run.
    #[test]
    fn a_newer_schedule_cancel_never_answers_a_push_failure() {
        let at_sha = vec![wf_run_with_id(
            "cli-ci",
            "head",
            "completed",
            "failure",
            "2026-10-31T08:00:00Z",
            "push",
            42,
        )];
        let on_main = vec![
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "failure",
                "2026-10-31T08:00:00Z",
                "push",
                42,
            ),
            wf_run_with_id(
                "cli-ci",
                "head",
                "completed",
                "cancelled",
                "2026-10-31T08:15:00Z",
                "schedule",
                42,
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &on_main),
            serde_json::json!({
                "verdict": "red", "workflow": "cli-ci", "sha": "head"
            })
        );
    }

    /// The pending specimen: cli-ci failed at 40bde08 (the previous head)
    /// and the newer head 6889efa is still running. The verdict is pending
    /// and the line names the previous head's red instead of leaving it to
    /// archaeology, while the merge gate still reads no red.
    #[test]
    fn a_red_run_on_the_previous_head_rides_the_pending_line_while_the_head_runs() {
        let at_sha = vec![wf_run_with_id(
            "cli-ci",
            "6889efa",
            "in_progress",
            "",
            "2026-09-30T11:30:00Z",
            "push",
            42,
        )];
        let on_main = vec![
            wf_run_with_id(
                "cli-ci",
                "40bde08",
                "completed",
                "failure",
                "2026-09-30T11:05:00Z",
                "push",
                42,
            ),
            wf_run_with_id(
                "cli-ci",
                "6889efa",
                "in_progress",
                "",
                "2026-09-30T11:30:00Z",
                "push",
                42,
            ),
        ];
        let token = token_at("6889efa", &at_sha, &on_main);
        assert_eq!(
            token,
            serde_json::json!({
                "verdict": "pending", "workflow": "cli-ci", "sha": "40bde08",
                "in_flight": "6889efa",
            })
        );
        assert_eq!(main_ci_red_run(&token), None);
    }

    /// Promotion moves the NEWEST failure onto the line and leaves the rest
    /// to the stale list: the previous head's red is live, the older one is
    /// archaeology with its own age line.
    #[test]
    fn the_pending_line_promotes_the_newest_failure_and_leaves_the_rest_stale() {
        let at_sha = vec![wf_run_with_id(
            "cli-ci",
            "head",
            "queued",
            "",
            "2026-09-30T10:00:00Z",
            "push",
            42,
        )];
        let on_main = vec![
            wf_run_event(
                "release",
                "old1",
                "completed",
                "failure",
                "2026-09-28T08:00:00Z",
                "workflow_dispatch",
            ),
            wf_run_with_id(
                "cli-ci",
                "prev",
                "completed",
                "failure",
                "2026-09-30T08:00:00Z",
                "push",
                42,
            ),
        ];
        assert_eq!(
            token_at("head", &at_sha, &on_main),
            serde_json::json!({
                "verdict": "pending", "workflow": "cli-ci", "sha": "prev",
                "in_flight": "head",
                "stale": [{
                    "workflow": "release", "sha": "old1",
                    "created_at": "2026-09-28T08:00:00Z",
                }],
            })
        );
    }

    /// The rendered line names the workflow and sha; a plain verdict is the
    /// word alone, legacy string tokens pass through untouched, and a live
    /// platform incident rides the explanation beside the verdict. The
    /// casualty discrimination feeding the attachment lives here too: only a
    /// cancelled, never-started, runnerless job set is a casualty - a
    /// started job (manual or timeout cancel), a failure conclusion, and an
    /// empty job set are causes.
    #[test]
    fn main_ci_render_names_the_failed_workflow_and_sha() {
        let red = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
        assert_eq!(main_ci_render(Some(&red)), "red (cli-ci at a1)".to_string());
        assert_eq!(
            main_ci_render(Some(&serde_json::json!({"verdict": "green"}))),
            "green".to_string()
        );
        assert_eq!(
            main_ci_render(Some(&Value::String("green".into()))),
            "green".to_string()
        );
        assert_eq!(main_ci_render(None), "-".to_string());
        let casualty = serde_json::json!({
            "name": "cargo audit", "status": "completed", "conclusion": "cancelled",
            "runner_name": null, "started_at": null, "completed_at": "2026-10-05T19:48:00Z",
        });
        assert!(crate::gh_incident::cancelled_no_runner(&[casualty.clone()]));
        let ran_then_cancelled = serde_json::json!({
            "name": "cli-ci", "status": "completed", "conclusion": "cancelled",
            "runner_name": null, "started_at": "2026-10-05T19:27:00Z",
        });
        assert!(!crate::gh_incident::cancelled_no_runner(&[
            ran_then_cancelled
        ]));
        let test_failure = serde_json::json!({
            "name": "rollup", "status": "completed", "conclusion": "failure",
            "runner_name": null, "started_at": "2026-10-05T19:27:00Z",
        });
        assert!(!crate::gh_incident::cancelled_no_runner(&[test_failure]));
        assert!(!crate::gh_incident::cancelled_no_runner(&[]));
        let incidents = serde_json::json!([
            {"name": "Incident with Actions", "status": "investigating",
             "created_at": "2026-10-05T19:11:58Z", "updated_at": "2026-10-05T21:32:31Z"},
        ]);
        let mut with_incident = red.as_object().unwrap().clone();
        with_incident.insert("platform_incident".into(), incidents.clone());
        assert_eq!(
            main_ci_render(Some(&Value::Object(with_incident))),
            "red (cli-ci at a1) GitHub Actions incident: investigating since 2026-10-05T21:32:31Z"
                .to_string()
        );
        assert_eq!(
            crate::gh_incident::incident_line(&Value::Array(vec![])),
            "GitHub Actions incident: unknown since unknown"
        );
    }

    /// The merge gate's main-verdict read is the TTL-cached one: a fresh row
    /// answers (with the freshness stamp) and no live gh read runs behind it,
    /// the red-run shape is read in one accessor, and an expired row is a
    /// miss for the row op. The row store rides `FNO_GH_FACTS_DIR` so no
    /// test touches a real state root; the variable is process-global but
    /// nothing else in this binary reads it.
    #[test]
    fn the_merge_gates_main_verdict_read_is_ttl_cached() {
        let root = std::env::temp_dir().join(format!("fno-main-ci-cache-{}", std::process::id()));
        std::env::set_var("FNO_GH_FACTS_DIR", &root);
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let slug = crate::finalize::slug_from_git_remote(repo).expect("crate lives in a repo");
        let token = serde_json::json!({"verdict": "red", "workflow": "cli-ci", "sha": "a1"});
        assert!(crate::gh_cache::write_row(
            &root,
            "main-ci",
            &slug,
            None,
            &json!({ "token": token })
        ));
        let got = main_ci_reading_cached(repo).unwrap();
        assert_eq!(got["verdict"], json!("red"));
        assert_eq!(got["workflow"], json!("cli-ci"));
        assert_eq!(got["sha"], json!("a1"));
        assert!(crate::gh_cache::write_row(
            &root,
            "main-ci",
            &slug,
            None,
            &json!({ "token": json!("green") })
        ));
        assert_eq!(main_ci_reading_cached(repo).unwrap(), json!("green"));
        assert_eq!(
            main_ci_red_run(&got),
            Some(("cli-ci".to_string(), "a1".to_string()))
        );
        assert_eq!(main_ci_red_run(&Value::String("pending".into())), None);
        let kind_dir = root.join("main-ci");
        let path = std::fs::read_dir(&kind_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut row =
            serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        row["ts"] = json!(0.0);
        std::fs::write(&path, row.to_string()).unwrap();
        assert_eq!(
            crate::gh_cache::read_row(
                &root,
                "main-ci",
                &slug,
                None,
                Some(60),
                crate::gh_cache::now_secs()
            )["row"],
            Value::Null
        );
        std::env::remove_var("FNO_GH_FACTS_DIR");
        std::fs::remove_dir_all(&root).ok();
    }

    /// `pr status main` reads every workflow at the head sha. The filed
    /// trap: a newest-run probe returned a passing sibling and stayed
    /// silent while rust-ci was red. A queued sibling with no check run
    /// yet holds the verdict pending, never green. A failed read exits 4.
    #[test]
    fn status_main_reads_red_when_one_workflow_fails_beside_green_ones() {
        let mut runs = vec![wf_run(
            "rust-ci",
            "h",
            "completed",
            "failure",
            "2026-09-30T10:00:00Z",
        )];
        for name in ["cli-ci", "guards", "internal-refs", "stacked-base-guard"] {
            runs.push(wf_run(
                name,
                "h",
                "completed",
                "success",
                "2026-09-30T10:05:00Z",
            ));
        }
        let (receipt, code) = status_main_receipt(Ok(token_at("h", &runs, &[])));
        assert_eq!((receipt["verdict"].as_str(), code), (Some("red"), 1));
        assert_eq!(receipt["main_ci"], "red (rust-ci at h)");

        runs[0] = wf_run("rust-ci", "h", "queued", "", "2026-09-30T10:00:00Z");
        let (receipt, code) = status_main_receipt(Ok(token_at("h", &runs, &[])));
        assert_eq!((receipt["verdict"].as_str(), code), (Some("pending"), 2));

        let (receipt, code) = status_main_receipt(Err("gh api failed".into()));
        assert_eq!((receipt["verdict"].as_str(), code), (Some("error"), 4));
    }
}
