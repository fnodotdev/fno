use super::*;
use crate::acceptance_evidence::decide_probe_run;

fn done(dir: &std::path::Path, id: &str, probes: &str) -> Value {
    let plan = dir.join(format!("{id}.md"));
    std::fs::write(&plan, format!("---\ntitle: t\n{probes}\n---\n")).unwrap();
    json!({"id": id, "title": id, "status": "done", "plan_path": plan, "cwd": ""})
}

#[test]
fn symptom_recheck_files_one_regression_and_reads_only_its_key() {
    let tmp = tempfile::tempdir().unwrap();
    let mut open = done(tmp.path(), "x-o", "recheck_probes:\n  - \"exit 1\"");
    open["status"] = json!("in_review");
    let mut rows = vec![
        done(tmp.path(), "x-p", "recheck_probes:\n  - \"echo ok\""),
        done(tmp.path(), "x-c", "close_probes:\n  - \"exit 1\""),
        done(tmp.path(), "x-f", "recheck_probes:\n  - \"exit 3\""),
        open,
    ];
    let mut filed = Vec::new();
    let mut file = |c: &Candidate, _: &str| {
        filed.push(c.id.clone());
        Ok("x-new".to_string())
    };
    let body = walk(&rows, 0, true, &decide_probe_run, &mut file);
    assert_eq!(
        (body["checked"].as_u64(), body["passed"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(body["results"][1]["verdict"], "regressed");
    assert_eq!(filed, vec!["x-f".to_string()]);

    // The filed node is open and names the original: the next pass skips it.
    rows.push(json!({"id": "x-new", "status": "idea", "caused_by": "x-f"}));
    let mut never = |_: &Candidate, _: &str| -> Result<String, String> { panic!("refiled") };
    let body = walk(&rows, 0, true, &decide_probe_run, &mut never);
    assert_eq!(body["results"][1]["regression"], "x-new");
    assert_eq!(body["filed"], 0);

    // A recheck filing links by source_node_id alone.
    rows.pop();
    rows.push(json!({"id": "x-half", "title": "regression: x-f", "status": "idea", "source_node_id": "x-f"}));
    let body = walk(&rows, 0, true, &decide_probe_run, &mut never);
    assert_eq!(body["results"][1]["regression"], "x-half");
}

#[test]
fn symptom_recheck_never_files_on_flaky_or_undeterminable() {
    let c = Candidate {
        id: "x-a".into(),
        title: String::new(),
        plan: String::new(),
        cwd: String::new(),
        epic: None,
    };
    let fail = r#"{"reason":"exited 1","results":[{"verdict":"FAIL"}]}"#;
    let calls = std::cell::Cell::new(0);
    let flaky = |_: &[String]| {
        calls.set(calls.get() + 1);
        (if calls.get() == 1 { 1 } else { 0 }, fail.to_string())
    };
    assert_eq!(judge(&c, &flaky).0, "flaky");
    let blocked = |_: &[String]| (1, r#"{"results":[{"verdict":"BLOCKED"}]}"#.to_string());
    assert_eq!(judge(&c, &blocked).0, "undeterminable");
    assert_eq!(
        judge(&c, &|_: &[String]| (2, "{}".to_string())).0,
        "undeterminable"
    );

    // Over the cap, consecutive passes start 40 further on and wrap.
    let starts = (batch_start(100, 1), batch_start(100, 3), batch_start(5, 7));
    assert_eq!(starts, (40, 20, 0));
}
