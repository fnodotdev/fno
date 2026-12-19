use super::*;

#[test]
fn unfinished_names_the_innermost_open_step() {
    let stderr = format!(
            "{BEGAN}pr_facts\nauthorized-merge: step pr_facts took 0.4s\n\
             {BEGAN}checks_read\n{BEGAN}gh api repos/x\nauthorized-merge: step gh api repos/x took 3.0s\n\
             {BEGAN}gh pr view\n"
        );
    assert_eq!(unfinished(&stderr).as_deref(), Some("gh pr view"));
    let done = format!("{BEGAN}a\nauthorized-merge: step a took 0.1s\n");
    assert_eq!(unfinished(&done), None);
}

#[test]
fn finished_steps_preserve_nested_durations_and_ignore_bad_trace() {
    let trace = "authorized-merge: step coverage took 2.5s\nauthorized-merge: step coverage: law took 1.0s\nauthorized-merge: step invalid took NaNs\n";
    let steps = finished(trace);
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].name, "coverage");
    assert_eq!(steps[0].seconds, 2.5);
    assert_eq!(steps[1].seconds, 1.0);
}
