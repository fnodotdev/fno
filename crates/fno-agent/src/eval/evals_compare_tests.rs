use super::*;
use std::io::Write as _;

fn history(rows: &[(&str, &str, bool, &str)]) -> tempfile::NamedTempFile {
    let mut f = tempfile::NamedTempFile::new().unwrap();
    for (cohort, task, pass, status) in rows {
        let row = json!({
            "task_id": task, "tier": "capability", "pass": pass, "status": status,
            "variant": "baseline", "experiment_id": cohort, "bank_rev": cohort,
        });
        writeln!(f, "{row}").unwrap();
    }
    f
}

fn ids(view: &Value, key: &str) -> Vec<String> {
    view[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["task"].as_str().unwrap().to_string())
        .collect()
}

fn three(
    cohort: &'static str,
    task: &'static str,
    passes: [bool; 3],
) -> Vec<(&'static str, &'static str, bool, &'static str)> {
    passes
        .iter()
        .map(|p| (cohort, task, *p, "graded"))
        .collect()
}

#[test]
fn every_transition_lands_on_its_list_and_the_lists_print_before_the_rate() {
    let (t, f) = (true, false);
    let mut rows = Vec::new();
    for (task, a, b) in [
        ("fixed", [f, f, f], [t, t, t]),
        ("regressed", [t, t, t], [f, f, f]),
        ("wobbled", [t, t, t], [t, f, t]),
        ("stuck", [f, f, f], [f, t, f]),
        ("steady", [t, t, t], [t, t, t]),
    ] {
        rows.extend(three("a", task, a));
        rows.extend(three("b", task, b));
    }
    let h = history(&rows);
    let parsed = read_rows(h.path().to_str().unwrap(), None, None);
    let view = fold(&parsed, "a", "b", 3, &BTreeSet::new()).unwrap();
    assert_eq!(ids(&view, "fixed"), ["fixed"]);
    assert_eq!(ids(&view, "regressions"), ["regressed"]);
    assert_eq!(ids(&view, "now_flaky"), ["wobbled"]);
    assert_eq!(ids(&view, "still_failing"), ["stuck"]);
    assert_eq!(view["breaking"], json!(true));

    let text = render(&view);
    let at = |needle: &str| text.find(needle).unwrap();
    assert!(at("Fixed (") < at("Regressions ("));
    assert!(at("Regressions (") < at("Now flaky ("));
    assert!(at("Now flaky (") < at("Still failing ("));
    assert!(at("Still failing (") < at("Pass rate a"));
}

#[test]
fn a_dead_run_is_no_grade_and_the_live_runs_decide() {
    let mut rows = three("a", "lost", [true, true, true]);
    rows.extend(three("a", "gone", [true, true, true]));
    rows.push(("b", "lost", true, "graded"));
    rows.push(("b", "lost", true, "graded"));
    rows.push(("b", "lost", false, "unavailable"));
    rows.push(("b", "gone", false, "unavailable"));
    let h = history(&rows);
    let parsed = read_rows(h.path().to_str().unwrap(), None, None);
    let view = fold(&parsed, "a", "b", 3, &BTreeSet::new()).unwrap();
    assert_eq!(ids(&view, "errors"), ["gone"], "no live run reads error");
    assert_eq!(
        view.pointer("/b/counts/always_pass"),
        Some(&json!(1)),
        "2 of 2 live passes"
    );
    assert_eq!(
        view.pointer("/b/dead_runs"),
        Some(&json!({"gone": 3, "lost": 1}))
    );
    let rate = json!({"passes": 2, "grades": 2});
    assert_eq!(view.pointer("/b/pass_rate"), Some(&rate));
    assert!(render(&view).contains("Dead runs b: gone (3), lost (1)"));
}
