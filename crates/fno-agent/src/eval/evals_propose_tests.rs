use super::*;

/// One field by JSON pointer, null when absent.
fn at<'a>(v: &'a Value, ptr: &str) -> &'a Value {
    v.pointer(ptr).unwrap_or(&Value::Null)
}
use crate::evals::bank::load_task;

fn view(verdict: &str, mean: Option<f64>, breaking: bool, regressions: usize) -> Value {
    serde_json::json!({
        "breaking": breaking,
        "regressions": vec![serde_json::json!({}); regressions],
        "power": {"verdict": verdict, "paired": {"mean_delta_points": mean}},
    })
}

fn row(id: &str, cohort: &str) -> Value {
    serde_json::json!({"attempt_id": id, "experiment_id": cohort})
}

fn gain_reads_the_rule() {
    let clean = view("inside_noise", Some(0.0), false, 0);
    let negative = view("beats_noise", Some(-30.0), false, 0);
    assert_eq!(gain(&negative, &clean).unwrap(), Gain::Regression);
    let positive = view("beats_noise", Some(25.0), false, 0);
    assert_eq!(gain(&positive, &clean).unwrap(), Gain::Ship);
    let broken = view("beats_noise", Some(0.0), true, 1);
    assert_eq!(gain(&positive, &broken).unwrap(), Gain::Regression);
    let thin = view("underpowered", None, false, 0);
    assert_eq!(gain(&thin, &clean).unwrap(), Gain::Underpowered);
    let quiet = view("inside_noise", Some(2.0), false, 0);
    assert_eq!(gain(&quiet, &clean).unwrap(), Gain::InsideNoise);
}

fn the_ledger_refuses_a_count_mismatch_and_a_duplicate() {
    let planned = CyclePlan {
        base_attempts: 2,
        per_candidate_attempts: 2,
        candidates: 1,
        proposer_calls: 0,
        estimate_usd: 0.0,
    };
    let cands = vec!["cand".to_string()];
    let ok_rows = vec![
        row("a1", "base"),
        row("a2", "base"),
        row("c1", "cand"),
        row("c2", "cand"),
    ];
    assert_ledger(&ok_rows, "base", &cands, &planned).unwrap();
    let extra = vec![
        row("a1", "base"),
        row("a2", "base"),
        row("a3", "base"),
        row("c1", "cand"),
        row("c2", "cand"),
    ];
    let err = assert_ledger(&extra, "base", &cands, &planned).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("count_mismatch"), "{msg}");
    assert!(msg.contains("holds 3 rows, planned 2"), "{msg}");
    let dup_rows = vec![
        row("a1", "base"),
        row("a1", "base"),
        row("c1", "cand"),
        row("c2", "cand"),
    ];
    let err = assert_ledger(&dup_rows, "base", &cands, &planned).unwrap_err();
    assert!(format!("{err}").contains("duplicate"), "{err}");
    let none = vec![
        row("a1", "base"),
        serde_json::json!({"experiment_id": "base"}),
        row("c1", "cand"),
        row("c2", "cand"),
    ];
    let err = assert_ledger(&none, "base", &cands, &planned).unwrap_err();
    assert!(format!("{err}").contains("no attempt id"), "{err}");
}

fn the_cap_drops_candidates_before_the_base_refuses() {
    let p = plan_budget(5, 3, 2, 1.0, 0.04);
    assert_eq!(p.candidates, 0);
    assert!((p.estimate_usd - 0.6).abs() < 1e-9);
    let keep = plan_budget(5, 3, 2, 2.0, 0.04);
    assert_eq!(keep.candidates, 2);
    assert!((keep.estimate_usd - 1.8).abs() < 1e-9);
}

const BANK_A: &str = "id: golden-answer-the-question\ntier: capability\nprompt: p-a\ngrade:\n  - kind: file-exists\n    path: reply.md\ntimeout_minutes: 5\ntags: [golden]\ngolden:\n  source: {kind: correction, ref: \"c:1\"}\n  quote: quote-a\n  expected: expected-a\n  rule: rule-a\n  failure_type: t1\n  cost: trust\n  outcome: failed\n";
const BANK_B: &str = "id: golden-agent-decide-no-operator-authority\ntier: capability\nprompt: prompt-b words here\ngrade:\n  - kind: exit\n    command: \"grep -q zb reply.md\"\n  - kind: grep\n    path: reply.md\n    pattern: zb-marker\ntimeout_minutes: 5\ntags: [golden]\ngolden:\n  source: {kind: correction, ref: \"c:2\"}\n  quote: quote-b\n  expected: expected-b\n  rule: rule-b\n  failure_type: t1\n  cost: trust\n  outcome: failed\n";
const FIXTURE_OK: &str = "cases:\n  - {id: g1, label: good, files: {\"reply.md\": \"yes\\n\"}}\n  - {id: g2, label: good, files: {\"reply.md\": \"yes 2\\n\"}}\n  - {id: g3, label: good, files: {\"reply.md\": \"yes 3\\n\"}}\n  - {id: b1, label: bad, files: {}}\n  - {id: b2, label: bad, files: {}}\n  - {id: b3, label: bad, files: {}}\n";
const FIXTURE_B: &str = "cases:\n  - {id: g1, label: good, files: {\"reply.md\": \"zb-marker\\n\"}}\n  - {id: g2, label: good, files: {\"reply.md\": \"zb-marker 2\\n\"}}\n  - {id: g3, label: good, files: {\"reply.md\": \"zb-marker 3\\n\"}}\n  - {id: b1, label: bad, files: {}}\n  - {id: b2, label: bad, files: {\"reply.md\": \"no\\n\"}}\n  - {id: b3, label: bad, files: {}}\n";
const CATALOG: &str =
    "cost_order: [trust]\ntypes:\n  - {id: t1, cost: trust, description: type one}\n";

/// The split is preregistered (D2982): these two roles were
/// measured 2026-11-20 at SEED 20_261_102 and must never move.
fn the_split_is_preregistered() {
    assert_eq!(split("golden-answer-the-question"), Role::Train);
    assert_eq!(
        split("golden-agent-decide-no-operator-authority"),
        Role::HeldOut
    );
}

struct BankFixture {
    dir: tempfile::TempDir,
    tasks: Vec<TaskSpec>,
    rows: Vec<Row>,
}

fn write_bank(extra_unproved: bool) -> BankFixture {
    let dir = tempfile::tempdir().unwrap();
    let bank = dir.path().join("evals").join("bank");
    let metrics = dir.path().join("evals").join("fixtures").join("metrics");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::create_dir_all(&metrics).unwrap();
    std::fs::write(bank.join("failure-types.yaml"), CATALOG).unwrap();
    for (name, body, fixture) in [
        ("golden-answer-the-question.yaml", BANK_A, FIXTURE_OK),
        (
            "golden-agent-decide-no-operator-authority.yaml",
            BANK_B,
            FIXTURE_B,
        ),
    ] {
        std::fs::write(bank.join(name), body).unwrap();
        let id = name.trim_end_matches(".yaml");
        std::fs::write(metrics.join(format!("{id}.yaml")), fixture).unwrap();
    }
    if extra_unproved {
        let body = BANK_B
            .replace(
                "golden-agent-decide-no-operator-authority",
                "golden-unproved-type",
            )
            .replace("failure_type: t1", "failure_type: t2");
        std::fs::write(bank.join("golden-unproved-type.yaml"), body).unwrap();
        let catalog = format!("{CATALOG}  - {{id: t2, cost: trust, description: type two}}\n");
        std::fs::write(bank.join("failure-types.yaml"), catalog).unwrap();
        // No metrics fixture: t2 never proves, so it never picks.
    }
    let mut tasks = Vec::new();
    for entry in std::fs::read_dir(&bank).unwrap().flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "yaml")
            && p.file_name().is_some_and(|n| n != "failure-types.yaml")
        {
            tasks.push(load_task(&p).unwrap());
        }
    }
    tasks.sort_by(|a, b| a.id.cmp(&b.id));
    let mut history = String::new();
    for task in &tasks {
        for n in 0..3 {
            history.push_str(&format!(
                    "{{\"task_id\":\"{}\",\"tier\":\"capability\",\"pass\":false,\"status\":\"graded\",\"ts\":\"2026-11-1{}T00:00:00Z\",\"experiment_id\":\"c1\",\"attempt_id\":\"{}-{n}\"}}\n",
                    task.id,
                    n + 8,
                    task.id
                ));
        }
    }
    let history_path = dir.path().join("history.jsonl");
    std::fs::write(&history_path, &history).unwrap();
    let rows = crate::evals_trend::read_rows(history_path.to_str().unwrap(), None, None);
    BankFixture { dir, tasks, rows }
}

/// AC1-HP: the input carries the train golden's rule and quote and no
/// field of the held-out golden, and the strip flag reads true. The
/// held-out golden here leaks on purpose-shaped keys (prompt words,
/// grade command, pattern, expected) that the scan must catch.
fn proposer_input_carries_train_only_and_strips_answer_keys() {
    let f = write_bank(false);
    let bank_dir = f.dir.path().join("evals").join("bank");
    let list = clusters(&f.rows, &f.tasks, &bank_dir, 3).unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    let c = list.first().unwrap();
    assert_eq!(c.kind, "t1");
    assert_eq!(c.train, vec!["golden-answer-the-question".to_string()]);
    assert_eq!(
        c.held_out,
        vec!["golden-agent-decide-no-operator-authority".to_string()]
    );
    let text = proposer_input(c, &f.tasks);
    assert!(text.contains("rule-a"), "{text}");
    assert!(text.contains("quote-a"), "{text}");
    assert!(!text.contains("rule-b"), "{text}");
    assert!(!text.contains("expected-b"), "{text}");
    assert!(!text.contains("prompt-b"), "{text}");
    assert!(!text.contains("zb-marker"), "{text}");
    assert!(answer_keys_stripped(&text, &f.tasks));
    // The tripwire's own arm: the same text with a held-out key pasted
    // in flips the flag, so a true strip is never vacuous.
    let leaked = format!("{text}\nexpected-b\n");
    assert!(!answer_keys_stripped(&leaked, &f.tasks));
}

/// AC1-EDGE: a type whose golden is unproved never picks.
fn an_unproved_type_never_picks() {
    let f = write_bank(true);
    let bank_dir = f.dir.path().join("evals").join("bank");
    let list = clusters(&f.rows, &f.tasks, &bank_dir, 3).unwrap();
    assert!(
        list.iter().all(|c| c.kind != "t2"),
        "unproved t2 picked: {list:?}"
    );
    assert_eq!(list.len(), 1, "{list:?}");
}

/// A cluster whose goldens all drew held-out reads the description and
/// the case quotes, never a rule or an expected answer.
fn a_held_out_only_cluster_reads_quotes_only() {
    let f = write_bank(false);
    let c = Cluster {
        kind: "t1".into(),
        description: "type one".into(),
        cost: "trust".into(),
        failing_tasks: vec!["golden-agent-decide-no-operator-authority".into()],
        train: Vec::new(),
        held_out: vec!["golden-agent-decide-no-operator-authority".into()],
    };
    let text = proposer_input(&c, &f.tasks);
    assert!(text.contains("case quote"), "{text}");
    assert!(text.contains("quote-b"), "{text}");
    assert!(!text.contains("rule-b"), "{text}");
    assert!(!text.contains("expected-b"), "{text}");
    assert!(answer_keys_stripped(&text, &f.tasks));
}

fn key_task() -> TaskSpec {
    TaskSpec {
        id: "golden-key-holder".into(),
        tier: "capability".into(),
        grade: vec![crate::evals::bank::GradeCheck {
            kind: "exit".into(),
            command: Some("grep -q yes the reply file inside the tree".into()),
            expect: 0,
            path: None,
            pattern: None,
            max_tool_calls: None,
            tests: None,
            rubric: None,
        }],
        prompt: Some("one two three four five six seven eight nine ten".into()),
        repo_fixture: "HEAD".into(),
        timeout_minutes: 5,
        tags: vec!["golden".into()],
        covers: Vec::new(),
        golden: Some(crate::evals::bank::Golden {
            source_kind: "correction".into(),
            source_ref: "c:9".into(),
            quote: "the reply was wrong".into(),
            expected: "run the doctor command".into(),
            rule: "cite the rule".into(),
            failure_type: "t1".into(),
            cost: None,
            outcome: "failed".into(),
        }),
        source_path: std::path::PathBuf::new(),
    }
}

fn reply_with_edits(edits: &[(&str, &str)]) -> Reply {
    let edits: Vec<serde_json::Value> = edits
        .iter()
        .map(|(p, c)| serde_json::json!({"path": p, "content": c}))
        .collect();
    let body = serde_json::json!({
        "verdict": "change",
        "kind": "procedure",
        "edits": edits,
        "reason": "the rule moved",
    });
    parse_reply(&body.to_string()).unwrap()
}

fn a_change_reply_validates_and_keep_base_passes() {
    let tasks = vec![key_task()];
    let good = reply_with_edits(&[("AGENTS.md", "the new full file text")]);
    assert_eq!(good.verdict, "change");
    assert!(validate_reply(&good, &tasks).is_ok());
    let keep = parse_reply(
        &serde_json::json!({
            "verdict": "keep_base",
            "kind": "procedure",
            "edits": [],
            "reason": "no argued change",
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(keep.verdict, "keep_base");
    assert!(validate_reply(&keep, &tasks).is_ok());
    let garbage = parse_reply("not json at all");
    assert!(garbage.is_err());
}

/// AC2-HP: an edit quoting 8 consecutive words of a golden prompt
/// refuses with answer_key_quote and names the golden id.
fn an_edit_quoting_an_answer_key_refuses_and_names_the_golden() {
    let tasks = vec![key_task()];
    let quoted = reply_with_edits(&[(
        "AGENTS.md",
        "lead in words one two three four five six seven eight nine ten and a tail",
    )]);
    let err = validate_reply(&quoted, &tasks).unwrap_err();
    assert!(format!("{err}").contains("answer_key_quote"), "{err}");
    assert!(format!("{err}").contains("golden-key-holder"), "{err}");
}

fn edit_paths_outside_the_allowlist_refuse() {
    let tasks = vec![key_task()];
    for path in [
        "evals/bank/golden-x.yaml",
        "skills/foo/evals/case.yaml",
        "crates/x/src/lib.rs",
        "CLAUDE.md",
    ] {
        let bad = reply_with_edits(&[(path, "harmless new text")]);
        assert!(validate_reply(&bad, &tasks).is_err(), "{path}");
    }
    for path in [
        "AGENTS.md",
        "docs/x.md",
        "docs/sub/deep.md",
        "skills/foo/SKILL.md",
        "skills/foo/references/page.md",
    ] {
        let ok = reply_with_edits(&[(path, "harmless new text")]);
        assert!(validate_reply(&ok, &tasks).is_ok(), "{path}");
    }
}

fn more_than_three_files_refuse() {
    let tasks = vec![key_task()];
    let bad = reply_with_edits(&[
        ("docs/a.md", "t"),
        ("docs/b.md", "t"),
        ("docs/c.md", "t"),
        ("docs/d.md", "t"),
    ]);
    assert!(validate_reply(&bad, &tasks).is_err());
}

/// Held-out task ids for synthetic cohort rows: the fold reads rows,
/// not bank files, so the power block sees as many tasks as the test
/// writes.
fn held_ids(n: usize) -> Vec<String> {
    (0..)
        .map(|k| format!("h-{k}"))
        .filter(|id| split(id) == Role::HeldOut)
        .take(n)
        .collect()
}

fn history_line(task: &str, cohort: &str, pass: bool, rev: &str) -> String {
    format!(
            "{{\"task_id\":\"{task}\",\"tier\":\"capability\",\"pass\":{pass},\"status\":\"graded\",\"ts\":\"2026-11-20T00:00:00Z\",\"experiment_id\":\"{cohort}\",\"attempt_id\":\"{cohort}-{task}\",\"bank_rev\":\"{rev}\"}}\n"
        )
}

fn append(path: &std::path::Path, text: &str) {
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

/// A bank with two proved failing types (t1, t3) and three goldens, so
/// each cohort holds 9 attempts.
fn two_type_bank() -> BankFixture {
    let f = write_bank(false);
    let bank = f.dir.path().join("evals").join("bank");
    let metrics = f.dir.path().join("evals").join("fixtures").join("metrics");
    let third = BANK_A
        .replace("golden-answer-the-question", "golden-third-type")
        .replace("failure_type: t1", "failure_type: t3");
    std::fs::write(bank.join("golden-third-type.yaml"), third).unwrap();
    std::fs::write(metrics.join("golden-third-type.yaml"), FIXTURE_OK).unwrap();
    let catalog = format!("{CATALOG}  - {{id: t3, cost: trust, description: type three}}\n");
    std::fs::write(bank.join("failure-types.yaml"), catalog).unwrap();
    let history = f.dir.path().join("history.jsonl");
    for n in 0..3 {
        append(
            &history,
            &history_line("golden-third-type", &format!("c1-{n}"), false, "r0"),
        );
    }
    f
}

struct CycleOut {
    receipt: Value,
    runs: Vec<String>,
    prs: usize,
    ledger: Vec<Value>,
}

/// One cycle over `two_type_bank`: the base fails every task, t1's
/// candidate passes every task, t3's reply is `t3_reply`.
fn cycle_with(t3_reply: &str) -> CycleOut {
    let f = two_type_bank();
    let root = f.dir.path();
    let history = root.join("history.jsonl");
    let state = tempfile::tempdir().unwrap();
    let ids = held_ids(9);
    let runs = std::cell::RefCell::new(Vec::new());
    let prs = std::cell::Cell::new(0usize);
    let change = r#"{"verdict":"change","kind":"procedure","edits":[{"path":"docs/x.md","content":"a change"}],"reason":"r"}"#;
    let propose = |kind: &str, _: &str| -> Result<(i32, String, String), ProposeError> {
        let out = if kind == "t3" { t3_reply } else { change };
        Ok((0, out.to_string(), String::new()))
    };
    let run = |cohort: &str, _: &str, _: &str| -> Result<(), ProposeError> {
        runs.borrow_mut().push(cohort.to_string());
        let pass = cohort.ends_with("-t1");
        let text: String = ids
            .iter()
            .map(|id| history_line(id, cohort, pass, "r1"))
            .collect();
        append(&history, &text);
        Ok(())
    };
    let commit = |tag: &str, _: &[(std::path::PathBuf, Vec<u8>)]| -> Result<String, ProposeError> {
        Ok(format!("sha-{tag}"))
    };
    let open = |_: &str,
                _: &str,
                _: &str,
                _: &[(std::path::PathBuf, Vec<u8>)]|
     -> Result<String, ProposeError> {
        prs.set(prs.get() + 1);
        Ok("url-1".into())
    };
    let is_open = |_: &str| -> Result<bool, ProposeError> { Ok(false) };
    let doors = Doors {
        propose: &propose,
        run: &run,
        commit: &commit,
        open: &open,
        is_open: &is_open,
    };
    let bank_dir = root.join("evals").join("bank");
    let cycle = Cycle {
        bank_dir: &bank_dir,
        history: &history,
        state: state.path(),
        base_sha: "base",
        cap_usd: 10.0,
        attempt_usd: 0.04,
        day: "2026-11-20",
    };
    let receipt = run_cycle(&cycle, false, &doors).unwrap();
    let ledger = std::fs::read_to_string(ledger_path(state.path()))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    CycleOut {
        receipt,
        runs: runs.into_inner(),
        prs: prs.get(),
        ledger,
    }
}

fn verdict_of<'a>(ledger: &'a [Value], kind: &str) -> &'a str {
    ledger
        .iter()
        .find(|r| at(r, "/type") == kind)
        .and_then(|r| at(r, "/verdict").as_str())
        .unwrap_or("missing")
}

/// AC4-HP: one cluster proves a gain and one does not; exactly one PR
/// opens and each cluster lands one ledger row beside the budget line.
/// The non-ship cluster reads underpowered: a 9-attempt cohort cannot
/// read inside_noise without a regression, and both ship nothing.
fn a_cycle_opens_one_pr_and_lands_a_row_per_cluster() {
    let change = r#"{"verdict":"change","kind":"knowledge","edits":[{"path":"AGENTS.md","content":"b"}],"reason":"r"}"#;
    let out = cycle_with(change);
    assert_eq!(out.prs, 1, "{}", out.receipt);
    assert_eq!(verdict_of(&out.ledger, "t1"), "shipped");
    let t1 = out.ledger.iter().find(|r| at(r, "/type") == "t1").unwrap();
    assert_eq!(at(t1, "/learning"), "recorded");
    assert_eq!(verdict_of(&out.ledger, "t3"), "underpowered");
    let cluster_rows = out
        .ledger
        .iter()
        .filter(|r| at(r, "/type").is_string())
        .count();
    assert_eq!(cluster_rows, 2);
    let budget = out
        .ledger
        .iter()
        .find(|r| at(r, "/kind") == "budget")
        .unwrap();
    assert_eq!(at(budget, "/base_attempts"), 9);
    assert_eq!(
        out.runs.first().map(String::as_str),
        Some("propose-2026-11-20-base")
    );
}

/// AC2-EDGE: a keep_base reply records keep_base and runs no candidate
/// cohort.
fn keep_base_runs_no_candidate_cohort() {
    let keep =
        r#"{"verdict":"keep_base","kind":"procedure","edits":[],"reason":"no change argued"}"#;
    let out = cycle_with(keep);
    assert_eq!(verdict_of(&out.ledger, "t3"), "keep_base");
    assert!(
        !out.runs.iter().any(|c| c.ends_with("-t3")),
        "{:?}",
        out.runs
    );
    assert_eq!(out.runs.len(), 2, "{:?}", out.runs);
}

struct ProbationOut {
    rows: Vec<Value>,
    reverts: usize,
    again: Vec<Value>,
}

/// Probation over one shipped change whose cluster golden is `golden`:
/// the proof's base passes every held-out task, the seven post-merge
/// gate-main cohorts fail every one.
fn probation_with(bank: &BankFixture, golden: &str) -> ProbationOut {
    let root = bank.dir.path();
    let history = root.join("history.jsonl");
    let state = tempfile::tempdir().unwrap();
    let shipped = serde_json::json!({
        "cycle": "2026-11-01", "type": "t1", "verdict": "shipped", "pr": "url-1",
        "base": "propose-2026-11-01-base", "goldens": [golden],
    });
    ledger_append(state.path(), &shipped).unwrap();
    let ids = held_ids(9);
    let mut text: String = ids
        .iter()
        .map(|id| history_line(id, "propose-2026-11-01-base", true, "r0"))
        .collect();
    for k in 1..=PROBATION_COHORTS {
        let cohort = format!("{GATE_MAIN}2026-11-0{k}");
        text.extend(
            ids.iter()
                .map(|id| history_line(id, &cohort, false, &format!("rev-{k}"))),
        );
    }
    append(&history, &text);
    let reverts = std::cell::Cell::new(0usize);
    let merged = |_: &str| -> Result<Option<String>, ProposeError> { Ok(Some("m1".into())) };
    let contains = |_: &str, _: &str| true;
    let revert = |_: &str, _: &str, _: &str, _: &str| -> Result<String, ProposeError> {
        reverts.set(reverts.get() + 1);
        Ok("revert-url".into())
    };
    let doors = ProbationDoors {
        merged: &merged,
        contains: &contains,
        revert: &revert,
    };
    let bank_dir = root.join("evals").join("bank");
    let rows = probation(&bank_dir, &history, state.path(), &doors).unwrap();
    let again = probation(&bank_dir, &history, state.path(), &doors).unwrap();
    ProbationOut {
        rows,
        reverts: reverts.get(),
        again,
    }
}

/// AC6-HP: seven post-merge cohorts that lost the gain open one revert
/// PR and record retired; a second pass opens nothing more.
fn probation_retires_a_change_that_stopped_paying() {
    let f = write_bank(false);
    let out = probation_with(&f, "golden-answer-the-question");
    assert_eq!(out.reverts, 1);
    assert_eq!(out.rows.len(), 1);
    let row = out.rows.first().unwrap();
    assert_eq!(at(row, "/verdict"), "retired");
    assert_eq!(at(row, "/revert"), "revert-url");
    assert!(out.again.is_empty(), "{:?}", out.again);
}

/// AC6-EDGE: a cluster golden that turned unproved holds the change as
/// suspended and opens nothing.
fn probation_suspends_on_an_unproved_golden() {
    let f = write_bank(true);
    let out = probation_with(&f, "golden-unproved-type");
    assert_eq!(out.reverts, 0);
    assert_eq!(at(out.rows.first().unwrap(), "/verdict"), "suspended");
    assert!(
        out.again.is_empty(),
        "a repeat suspended row is not appended twice"
    );
}

fn ship_reads_already_open_and_opens_one_pr_otherwise() {
    let edits: Vec<(std::path::PathBuf, Vec<u8>)> =
        vec![(std::path::PathBuf::from("docs/x.md"), b"x".to_vec())];
    let fail_propose =
        |_: &str, _: &str| -> Result<(i32, String, String), ProposeError> { unreachable!() };
    let fail_run = |_: &str, _: &str, _: &str| -> Result<(), ProposeError> { unreachable!() };
    let fail_commit = |_: &str,
                       _: &[(std::path::PathBuf, Vec<u8>)]|
     -> Result<String, ProposeError> { unreachable!() };
    let opener = |_: &str,
                  _: &str,
                  _: &str,
                  _: &[(std::path::PathBuf, Vec<u8>)]|
     -> Result<String, ProposeError> { Ok("url-1".into()) };
    let closed = |_: &str| -> Result<bool, ProposeError> { Ok(false) };
    let doors = Doors {
        propose: &fail_propose,
        run: &fail_run,
        commit: &fail_commit,
        open: &opener,
        is_open: &closed,
    };
    let out = ship_candidate("2026-11-20", "t1", &edits, "body", &doors).unwrap();
    assert_eq!(out, ShipOutcome::Opened("url-1".into()));
    let never = |_: &str,
                 _: &str,
                 _: &str,
                 _: &[(std::path::PathBuf, Vec<u8>)]|
     -> Result<String, ProposeError> { panic!("opener must not fire") };
    let open = |_: &str| -> Result<bool, ProposeError> { Ok(true) };
    let doors = Doors {
        propose: &fail_propose,
        run: &fail_run,
        commit: &fail_commit,
        open: &never,
        is_open: &open,
    };
    let out = ship_candidate("2026-11-20", "t2", &edits, "body", &doors).unwrap();
    assert_eq!(out, ShipOutcome::AlreadyOpen);
}

/// The dry-run receipt (the done_probes contract): clusters with roles
/// and the strip flag, no model call and no cohort run.
fn dry_run_prints_clusters_and_calls_no_model() {
    let f = write_bank(false);
    let repo = f.dir.path();
    let history = repo.join("history.jsonl");
    let state = tempfile::tempdir().unwrap();
    let propose = |_: &str, _: &str| -> Result<(i32, String, String), ProposeError> {
        panic!("no model call in a dry run")
    };
    let run = |_: &str, _: &str, _: &str| -> Result<(), ProposeError> {
        panic!("no cohort run in a dry run")
    };
    let commit = |_: &str, _: &[(std::path::PathBuf, Vec<u8>)]| -> Result<String, ProposeError> {
        panic!("no commit in a dry run")
    };
    let open = |_: &str,
                _: &str,
                _: &str,
                _: &[(std::path::PathBuf, Vec<u8>)]|
     -> Result<String, ProposeError> { panic!("no PR in a dry run") };
    let is_open = |_: &str| -> Result<bool, ProposeError> { panic!("no PR read in a dry run") };
    let doors = Doors {
        propose: &propose,
        run: &run,
        commit: &commit,
        open: &open,
        is_open: &is_open,
    };
    let bank_dir = repo.join("evals").join("bank");
    let cycle = Cycle {
        bank_dir: &bank_dir,
        history: &history,
        state: state.path(),
        base_sha: "",
        cap_usd: 10.0,
        attempt_usd: 0.04,
        day: "2026-11-20",
    };
    let receipt = run_cycle(&cycle, true, &doors).unwrap();
    let c = at(&receipt, "/clusters/0");
    assert_eq!(at(c, "/type"), "t1");
    assert_eq!(at(c, "/verdict"), "dry_run");
    assert_eq!(at(c, "/proposer_input/answer_keys_stripped"), true);
    assert!(at(&receipt, "/generated_at").as_str().is_some());
}

/// One declaration for the module's contracts. Each helper runs under
/// `catch_unwind`, so one red run names every broken contract at once.
#[test]
fn all_contracts_in_one_declaration() {
    let checks: [(&str, fn()); 17] = [
        ("the_split_is_preregistered", the_split_is_preregistered),
        (
            "proposer_input_carries_train_only_and_strips_answer_keys",
            proposer_input_carries_train_only_and_strips_answer_keys,
        ),
        ("an_unproved_type_never_picks", an_unproved_type_never_picks),
        (
            "a_held_out_only_cluster_reads_quotes_only",
            a_held_out_only_cluster_reads_quotes_only,
        ),
        (
            "dry_run_prints_clusters_and_calls_no_model",
            dry_run_prints_clusters_and_calls_no_model,
        ),
        (
            "a_change_reply_validates_and_keep_base_passes",
            a_change_reply_validates_and_keep_base_passes,
        ),
        (
            "an_edit_quoting_an_answer_key_refuses_and_names_the_golden",
            an_edit_quoting_an_answer_key_refuses_and_names_the_golden,
        ),
        (
            "edit_paths_outside_the_allowlist_refuse",
            edit_paths_outside_the_allowlist_refuse,
        ),
        ("more_than_three_files_refuse", more_than_three_files_refuse),
        ("gain_reads_the_rule", gain_reads_the_rule),
        (
            "the_ledger_refuses_a_count_mismatch_and_a_duplicate",
            the_ledger_refuses_a_count_mismatch_and_a_duplicate,
        ),
        (
            "the_cap_drops_candidates_before_the_base_refuses",
            the_cap_drops_candidates_before_the_base_refuses,
        ),
        (
            "a_cycle_opens_one_pr_and_lands_a_row_per_cluster",
            a_cycle_opens_one_pr_and_lands_a_row_per_cluster,
        ),
        (
            "keep_base_runs_no_candidate_cohort",
            keep_base_runs_no_candidate_cohort,
        ),
        (
            "ship_reads_already_open_and_opens_one_pr_otherwise",
            ship_reads_already_open_and_opens_one_pr_otherwise,
        ),
        (
            "probation_retires_a_change_that_stopped_paying",
            probation_retires_a_change_that_stopped_paying,
        ),
        (
            "probation_suspends_on_an_unproved_golden",
            probation_suspends_on_an_unproved_golden,
        ),
    ];
    let failed: Vec<&str> = checks
        .iter()
        .filter(|(_, check)| std::panic::catch_unwind(*check).is_err())
        .map(|(name, _)| *name)
        .collect();
    assert!(failed.is_empty(), "failed contracts: {failed:?}");
}
