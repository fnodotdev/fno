use super::*;

fn run(id: u64, workflow: &str, status: &str, conclusion: &str) -> Value {
    let path = format!(".github/workflows/{workflow}.yml");
    json!({"id": id, "name": workflow, "path": path, "status": status, "conclusion": conclusion})
}

#[test]
fn running_ci_is_never_selected_for_look_restoration() {
    let runs = [
        run(1, "cli-ci", "in_progress", ""),
        run(2, "rust-ci", "in_progress", ""),
        run(3, "guards", "queued", ""),
        run(4, "merge-queue-gate", "queued", ""),
    ];
    let head = crate::ci_tier::head_of(&runs, "merge-queue-gate.yml");
    assert!(reruns(&head, &HashSet::from([1, 2, 3, 4])).is_empty());
}

#[test]
fn an_unknown_gate_reading_is_no_verdict() {
    use crate::authorized_merge::Blocker;
    let unknown = Blocker::unknown("visual_paint_paths_unknown", "file list unreadable");
    assert_eq!(verdict(Some(&unknown)), None);
    let held = Blocker::held("visual_approval", "look");
    assert_eq!(verdict(Some(&held)), Some(true));
    let pending = Blocker::held("visual_look_pending", "asked");
    assert_eq!(verdict(Some(&pending)), Some(false));
    assert_eq!(
        verdict(Some(&Blocker::held("review_not_posted", "x"))),
        None
    );
    assert_eq!(verdict(None), Some(false));
}

#[test]
fn the_answer_reruns_only_the_runs_this_arm_cancelled_at_that_head() {
    let row = |kind: &str, sha: &str, run: u64, ok: bool| json!({"type": kind, "data": {"slug": "o/r", "sha": sha, "runs": [{"run": run, "ok": ok}]}});
    let rows = [
        row(CANCEL_EVENT, "aaa", 1, true),
        row(CANCEL_EVENT, "aaa", 2, false),
        row(CANCEL_EVENT, "aaa", 5, true),
        row(RELEASE_EVENT, "aaa", 5, true),
        row(CANCEL_EVENT, "bbb", 3, true),
        row(CANCEL_EVENT, "aaa", 6, true),
        json!({"type": RELEASE_EVENT, "data": {"slug": "o/r", "sha": "aaa", "runs": [{"run": 6, "ok": false, "error": "This workflow run cannot be retried (HTTP 403)"}]}}),
    ];
    let ours = ours(&rows, "o/r", "aaa");
    assert_eq!(ours, HashSet::from([1]));
    let done = |id, workflow| run(id, workflow, "completed", "cancelled");
    let head = crate::ci_tier::head_of(
        &[done(1, "cli-ci"), done(2, "guards"), done(5, "release")],
        "merge-queue-gate.yml",
    );
    // 2 was cancelled by hand, and 5 was already rerun once.
    assert_eq!(reruns(&head, &ours), vec![1]);
}
