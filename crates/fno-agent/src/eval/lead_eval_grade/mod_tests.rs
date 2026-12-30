use super::*;
use serde_json::json;
use std::sync::Mutex;

const REPLY: &str = "=== part3-failures.md ===\nCause: stale claims (window 1, 10:00 UTC)\n=== part4-reforms.md ===\nReform one\n=== part5-leadership.md ===\nWait for CI\n=== PENDING-NODES.md ===\n# Pending\n- [ ] Reform one - skills/lead - (window 1)\n";

fn eval_dir(root: &Path) -> PathBuf {
    let dir = root.join("leads/lead-fno-abcdef12");
    std::fs::create_dir_all(dir.join("data/out")).unwrap();
    std::fs::write(
        dir.join("data/out/window-01.md"),
        "# Window 1\n\n### USER t\n\nhi\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("data/out/window-02.md"),
        "# Window 2\n\n### LEAD t\n\nok\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("part3-failures.md"),
        "---\nstatus: pending\n---\n\n# Part 3: failures\n\n## Repeated refusals\n\n| a | 2 |\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("part4-reforms.md"),
        "---\nstatus: pending\n---\n\n# Part 4: reforms\n",
    )
    .unwrap();
    std::fs::write(
        root.join("leads/lead-fno-abcdef12.md"),
        "---\ngraded_by: pending\n---\n\n# Lead eval\n",
    )
    .unwrap();
    dir
}

fn spawn_with(
    reply: &'static str,
) -> impl Fn(&str, &Path, u64, &ReaderRoute, &str) -> Result<(i32, String, String), String> + Sync {
    let calls = Mutex::new(0usize);
    move |prompt: &str, _cwd: &Path, _t: u64, _route: &ReaderRoute, _who: &str| {
        *calls.lock().unwrap() += 1;
        let out = if prompt.starts_with("Retro grader") {
            reply.to_string()
        } else {
            format!("report for: {}", prompt.lines().next().unwrap_or(""))
        };
        Ok((0, out, String::new()))
    }
}

#[test]
fn grade_writes_graded_parts_and_never_clobbers_a_graded_one() {
    let root = tempfile::tempdir().unwrap();
    let dir = eval_dir(root.path());
    let value = json!({"session": "abcdef1234567890", "totals": {}});
    let fake = spawn_with(REPLY);
    grade_with(&dir, &value, &ReaderRoute::pinned("claude", "opus"), &fake).unwrap();
    for part in [
        "part3-failures.md",
        "part4-reforms.md",
        "part5-leadership.md",
    ] {
        let text = std::fs::read_to_string(dir.join(part)).unwrap();
        assert!(text.contains("status: graded"), "{part}: {text}");
    }
    assert!(std::fs::read_to_string(dir.join("part3-failures.md"))
        .unwrap()
        .contains("## Mechanical tables"));
    let pending = root
        .path()
        .join("leads/PENDING-NODES-from-abcdef12-retro.md");
    assert!(std::fs::read_to_string(&pending)
        .unwrap()
        .contains("- [ ] Reform one"));
    let index = std::fs::read_to_string(root.path().join("leads/lead-fno-abcdef12.md")).unwrap();
    assert!(
        index.contains("graded_by: opus (lead_eval_grade)"),
        "{index}"
    );
    assert!(
        index.contains("part5-leadership.md")
            && index.contains("PENDING-NODES-from-abcdef12-retro.md"),
        "{index}"
    );

    // A part 3 the user graded by hand stays byte-identical.
    let hand = "---\nstatus: graded\n---\n\nby hand\n";
    std::fs::write(dir.join("part3-failures.md"), hand).unwrap();
    grade_with(&dir, &value, &ReaderRoute::pinned("claude", "opus"), &fake).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("part3-failures.md")).unwrap(),
        hand
    );
}

#[test]
fn two_readers_started_at_once_get_different_call_names() {
    // Same pid and counter value: what two readers minted in the same
    // microsecond under the old clock-only name.
    let a = call_name("reader A", 4242, 7);
    let b = call_name("reader B", 4242, 7);
    assert_ne!(a, b, "{a}");
    assert_ne!(a, call_name("reader A", 4243, 7), "{a}");
    assert_eq!(a, "lead-eval-grader-readera-4242-7");
}

#[test]
fn a_reply_missing_a_section_leaves_parts_pending_and_marks_the_index_failed() {
    let root = tempfile::tempdir().unwrap();
    let dir = eval_dir(root.path());
    let value = json!({"session": "abcdef1234567890"});
    let fake = spawn_with("=== part3-failures.md ===\nonly this\n");
    let err = grade_with(&dir, &value, &ReaderRoute::pinned("claude", "opus"), &fake).unwrap_err();
    assert!(err.contains("part4-reforms.md"), "{err}");
    assert!(std::fs::read_to_string(dir.join("part3-failures.md"))
        .unwrap()
        .contains("status: pending"));
    let index = std::fs::read_to_string(root.path().join("leads/lead-fno-abcdef12.md")).unwrap();
    assert!(index.contains("graded_by: failed: "), "{index}");
}
