use super::*;
use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fno-plan-doc-stamp-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture() -> &'static str {
    "---\ntitle: Char test\ncreated: 2026-05-01\nscope: single-project\nproject: fno\nexpected_url_count: 1\nkill_criteria:\n  - name: iteration_ceiling\n    predicate: iteration > 10\n    reason: too many\n---\n\n# Body content\n"
}

#[test]
fn stamp_then_graduate_contract() {
    let dir = tmp_dir("contract");
    let doc = dir.join("plan.md");
    std::fs::write(&doc, fixture()).unwrap();
    let r = cmd_stamp(
        &doc,
        "SID-X",
        &["https://example.com/pull/7".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0, "{}", r.message);
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(text.contains("status: in_review"));
    assert!(text.contains("shipped_at:"));
    assert!(text.contains("https://example.com/pull/7"));
    assert!(text.contains("SID-X"));
    assert!(text.contains("iteration_ceiling"));

    let r = cmd_graduate(&doc, false, None);
    assert_eq!(r.exit, 0, "{}", r.message);
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(text.contains("status: done"));
    assert!(text.contains("iteration_ceiling"));

    // Count waves, not PRs: a multi-wave plan holds in_review until the
    // last wave's URL lands, then graduates.
    let multi = dir.join("multi-wave.md");
    std::fs::write(
            &multi,
            "---\nstatus: draft\n---\n# Multi-wave\n\n## Execution Strategy\n\n```yaml\nexecution_mode: sequential\nwaves:\n  - wave: 1\n    mode: sequential\n    tasks: ['1.1']\n  - wave: 2\n    mode: sequential\n    tasks: ['2.1']\n  - wave: 3\n    mode: sequential\n    tasks: ['3.1']\ntasks:\n  - id: '1.1'\n    surface: ['a.rs']\n    verify: 'true'\n  - id: '2.1'\n    surface: ['b.rs']\n    verify: 'true'\n  - id: '3.1'\n    surface: ['c.rs']\n    verify: 'true'\n```\n",
        )
        .unwrap();
    let r = cmd_stamp(
        &multi,
        "w1",
        &["https://x/pr/1".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0, "{}", r.message);
    let r = cmd_graduate(&multi, false, None);
    assert_eq!(r.exit, 0, "{}", r.message);
    let text = std::fs::read_to_string(&multi).unwrap();
    assert!(text.contains("status: in_review"), "{text}");
    assert!(!text.contains("status: done"), "{text}");
    for n in 2..=3 {
        let r = cmd_stamp(
            &multi,
            "wn",
            &[format!("https://x/pr/{n}")],
            None,
            false,
            None,
        );
        assert_eq!(r.exit, 0, "{}", r.message);
    }
    let r = cmd_graduate(&multi, false, None);
    assert_eq!(r.exit, 0, "{}", r.message);
    assert!(std::fs::read_to_string(&multi)
        .unwrap()
        .contains("status: done"));
}

#[test]
fn graduate_cli_exits_3_naming_why_it_did_not_move() {
    let dir = tmp_dir("grad-cli");
    let doc = dir.join("plan.md");
    std::fs::write(
        &doc,
        "---\nstatus: in_review\nexpected_url_count: 2\n---\n# b\n",
    )
    .unwrap();
    let r = cmd_graduate_cli(&doc, false, None);
    assert_eq!(r.exit, 3, "{}", r.message);
    assert!(
        r.message.contains("0 URL(s) present; 2 required"),
        "{}",
        r.message
    );
    assert_eq!(cmd_graduate(&doc, false, None).exit, 0);

    let draft = dir.join("draft.md");
    std::fs::write(&draft, "---\nstatus: draft\n---\n# b\n").unwrap();
    let r = cmd_graduate_cli(&draft, false, None);
    assert_eq!(r.exit, 3, "{}", r.message);
    assert!(r.message.contains("status is draft"), "{}", r.message);

    let done = dir.join("done.md");
    std::fs::write(&done, "---\nstatus: done\n---\n# b\n").unwrap();
    assert_eq!(cmd_graduate_cli(&done, false, None).exit, 0);
}

#[test]
fn set_expected_contract_and_guards() {
    let dir = tmp_dir("setexp");
    let doc = dir.join("design.md");
    std::fs::write(&doc, "---\ntitle: Epic\nstatus: draft\n---\n# body\n").unwrap();
    let r = cmd_set_expected(&doc, 3, false);
    assert_eq!(r.exit, 0, "{}", r.message);
    assert!(std::fs::read_to_string(&doc)
        .unwrap()
        .contains("expected_url_count: 3"));

    let original = "---\ntitle: Epic\nstatus: draft\n---\n# body\n";
    std::fs::write(&doc, original).unwrap();
    let r = cmd_set_expected(&doc, 0, false);
    assert_ne!(r.exit, 0);
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), original);

    // Malformed frontmatter: non-zero exit, doc unchanged.
    let original = "---\nstatus: draft\n  stray: nested\n---\n# body\n";
    std::fs::write(&doc, original).unwrap();
    let r = cmd_set_expected(&doc, 3, false);
    assert_ne!(r.exit, 0);
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), original);
}

#[test]
fn stamp_idempotent_repeat_is_a_noop() {
    let dir = tmp_dir("idem");
    let doc = dir.join("plan.md");
    std::fs::write(&doc, "---\nstatus: draft\n---\n# body\n").unwrap();
    let r = cmd_stamp(
        &doc,
        "s1",
        &["https://x/pr/1".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0);
    let before = std::fs::read_to_string(&doc).unwrap();
    let r = cmd_stamp(
        &doc,
        "s1",
        &["https://x/pr/1".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0);
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), before);
    // AC4-HP: the lists land in the record fence, frontmatter keeps only
    // the scalar pr_url.
    let fm = &before[..before[3..].find("\n---").unwrap() + 3];
    assert!(
        !fm.contains("urls") && !fm.contains("session_ids"),
        "{before}"
    );
    assert!(fm.contains("pr_url: https://x/pr/1"), "{before}");
    assert!(
        before.contains("```yaml\nurls:\n  - https://x/pr/1\nsession_ids:\n  - s1\n```"),
        "{before}"
    );
    // A second ship appends inside the fence.
    let r = cmd_stamp(
        &doc,
        "s2",
        &["https://x/pr/2".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0, "{}", r.message);
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(text.contains("pr_url: https://x/pr/2"), "{text}");
    assert!(
        text.contains(
            "urls:\n  - https://x/pr/1\n  - https://x/pr/2\nsession_ids:\n  - s1\n  - s2\n```"
        ),
        "{text}"
    );
    // AC4-ERR: a legacy plan appends in frontmatter and never adds a copy.
    std::fs::write(
        &doc,
        "---\nstatus: draft\nurls: [https://x/pr/1]\n---\n# body\n",
    )
    .unwrap();
    let r = cmd_stamp(
        &doc,
        "s3",
        &["https://x/pr/3".to_string()],
        None,
        false,
        None,
    );
    assert_eq!(r.exit, 0, "{}", r.message);
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(
        text.contains("urls: [https://x/pr/1, https://x/pr/3]"),
        "{text}"
    );
    assert!(!text.contains("## Gate records"), "{text}");
}
