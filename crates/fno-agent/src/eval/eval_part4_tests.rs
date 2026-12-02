use super::*;

#[test]
fn unfilled_part4s_names_pending_and_skips_done() {
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("proj");
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    let plans = base.path().join("plans");
    std::fs::write(
        repo.join(".claude/settings.local.json"),
        format!(r#"{{"plansDirectory": "{}"}}"#, plans.display()),
    )
    .unwrap();
    let leads = plans.join("..").join("evals").join("leads");
    std::fs::create_dir_all(leads.join("lead-a-11111111")).unwrap();
    std::fs::create_dir_all(leads.join("lead-b-22222222")).unwrap();
    std::fs::create_dir_all(leads.join("lead-c-33333333")).unwrap();
    std::fs::write(
        leads.join("lead-a-11111111/part4-reforms.md"),
        "---\nstatus: pending\n---\n\n# Part 4: reforms\n",
    )
    .unwrap();
    std::fs::write(
        leads.join("lead-b-22222222/part4-reforms.md"),
        "---\nstatus: done\n---\n\n# Part 4: reforms\n",
    )
    .unwrap();
    // A multibyte character straddles byte 64 (27 header bytes + 36
    // ASCII): reading the head must not panic and must still find the
    // status line.
    let straddle = format!("---\nstatus: pending\n---\n\n# {}部after\n", "a".repeat(36));
    std::fs::write(leads.join("lead-c-33333333/part4-reforms.md"), straddle).unwrap();
    assert_eq!(
        unfilled_part4s(&repo),
        vec![
            leads.join("lead-a-11111111/part4-reforms.md"),
            leads.join("lead-c-33333333/part4-reforms.md"),
        ]
    );
}
