use super::*;
use crate::claims::test_env_lock;

#[test]
fn same_question_needs_subject_and_node_on_both_sides() {
    let q = |sn, nd, asn, and| same_question(sn, nd, asn, and);
    assert!(q(Some("s"), Some("x-1"), Some("s"), Some("x-1")));
    assert!(!q(Some("s"), Some("x-1"), Some("s"), Some("x-2")));
    assert!(!q(None, Some("x-1"), None, Some("x-1")));
    assert!(!q(Some("s"), None, Some("s"), None));
}

#[test]
fn only_an_open_status_waits_on_a_human() {
    let note = |status: &str| parse(&format!("---\nstatus: {status}\n---\n# t\n"));
    assert!(is_open(&note("open")));
    for done in ["resolved", "answered", "withdrawn", "draft"] {
        assert!(!is_open(&note(done)), "{done} must not count as open");
    }
}

const EXAMPLE: &str = r#"---
class: irreversible
status: open
node: x-aaaa
raised_by: lead-a792
raised_at: 2026-09-15T09:00:00Z
deadline: 2026-09-16T09:00:00Z
recommend: 2
on_silence: wait
---
# Rewrite release history to remove a leaked token

## What is being decided
Whether to force-push the release branch to remove a token that a commit leaked.

## Why it matters now
The token is live. Anyone with read access to the repo can use it until it is rotated or removed.

## Options
1. Force-push the branch without the commit. What happens next: every open PR on the branch must rebase, and forks keep the old commit.
2. Rotate the token and leave history alone. What happens next: the old token stops working in minutes, and nothing is rewritten.

## Recommendation
Option 2. It closes the risk and cannot break anyone's checkout.

## If no answer by the deadline
The lead waits. A force push cannot be undone.
"#;

#[test]
fn example_note_parses_clean_and_phones_complete() {
    let e = parse(EXAMPLE);
    assert_eq!(e.class, "irreversible");
    assert_eq!(e.title, "Rewrite release history to remove a leaked token");
    assert_eq!(e.node.as_deref(), Some("x-aaaa"));
    assert_eq!(e.recommend, Some(2));
    assert!(problems(&e).is_empty(), "{:?}", problems(&e));

    let (title, body) = phone_text(&e);
    assert_eq!(
        title,
        "fno escalation (irreversible): Rewrite release history to remove a leaked token"
    );
    assert!(body.contains("Whether to force-push"), "{body}");
    assert!(
        body.contains(
            "1. Force-push the branch without the commit What happens next: every open PR"
        ),
        "{body}"
    );
    assert!(body.contains("2. Rotate the token"), "{body}");
    assert!(body.contains("Recommended: option 2"), "{body}");
    assert!(
        body.contains("No answer by 2026-09-16T09:00:00Z: the lead waits"),
        "{body}"
    );
    assert!(!body.contains("x-aaaa"), "no id in the body: {body}");
}

#[test]
fn problems_names_each_defect() {
    let bad = parse(
            "---\nclass: fleet-config\nstatus: open\nraised_by: k\nraised_at: 2026-09-15T09:00:00Z\ndeadline: 2026-09-16T09:00:00Z\nrecommend: 1\non_silence: wait\n---\n# t\n\n## What is being decided\nd\n\n## Why it matters now\nw\n\n## Options\n1. Only one. What happens next: n.\n\n## Recommendation\nr\n\n## If no answer by the deadline\nx\n",
        );
    let found = problems(&bad);
    assert!(
        found
            .iter()
            .any(|p| p.contains("unknown class: fleet-config")),
        "{found:?}"
    );
    assert!(
        found.iter().any(|p| p.contains("fewer than two options")),
        "{found:?}"
    );

    let hasty = parse(
            "---\nclass: irreversible\nstatus: open\nraised_by: k\nraised_at: 2026-09-15T09:00:00Z\ndeadline: 2026-09-16T09:00:00Z\nrecommend: 1\non_silence: take-recommended\n---\n# t\n\n## What is being decided\nd\n\n## Why it matters now\nw\n\n## Options\n1. A. What happens next: n.\n2. B. What happens next: m.\n\n## Recommendation\nr\n\n## If no answer by the deadline\nx\n",
        );
    let found = problems(&hasty);
    assert!(
        found.iter().any(|p| p.contains("irreversible call waits")),
        "{found:?}"
    );
}

#[test]
fn a_section_no_field_reads_is_named() {
    let esc =
        parse("Pick one?\n\n## Options\n1. A.\n## The table\n| a |\n## Why it matters now\nsoon\n");
    assert_eq!(esc.unknown_sections, ["The table", "Why it matters now"]);
}

#[test]
fn the_probe_key_parses_from_the_frontmatter_fence() {
    let esc = crate::escalation::parse("---\nprobe: tag:v0.4.8\n---\n# T\n");
    assert_eq!(esc.probe, "tag:v0.4.8");
    let esc = crate::escalation::parse("---\nprobe: none\n---\n# T\n");
    assert_eq!(esc.probe, "none");
}

#[test]
fn a_law_change_reaches_the_user_like_the_other_user_classes() {
    let rules = crate::question_ladder::Rules::default();
    assert!(why_user_is_user_only(
        "law-change: it retires two laws",
        &rules
    ));
    assert!(!why_user_is_user_only("the user asked to see it", &rules));
    assert!(why_user_is_user_only("taste", &rules));
    assert!(!why_user_is_user_only("public-surface", &rules));
}

#[test]
fn overdue_needs_open_and_a_past_deadline() {
    let mut e = parse(EXAMPLE);
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-17T00:00:00Z").unwrap();
    assert!(overdue(&e, now.into()));
    e.status = "answered".to_string();
    assert!(!overdue(&e, now.into()));
    e.status = "open".to_string();
    let before = chrono::DateTime::parse_from_rfc3339("2026-09-15T00:00:00Z").unwrap();
    assert!(!overdue(&e, before.into()));
    e.deadline = "not a time".to_string();
    assert!(!overdue(&e, now.into()));
}

#[test]
fn vault_branch_refuses_temp_cwd_basename_fallback() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("fno-escalation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    // A vault only the HOME-side config knows: the throwaway cwd has none.
    std::fs::create_dir_all(base.join(".fno")).unwrap();
    std::fs::write(
        base.join(".fno/config.toml"),
        "[obsidian]\nenabled = true\nvault = \"vault\"\n",
    )
    .unwrap();
    // A throwaway cwd under a temp root, no project id, no git remote:
    // without the refusal the vault branch names it by its basename into
    // the REAL vault (the stray-dir leak this test pins).
    let cwd = std::env::temp_dir().join(format!("fnoe{}_", std::process::id()));
    std::fs::create_dir_all(&cwd).unwrap();
    let refused = vault_dir_with_home(&cwd, Some(&base), "questions");
    assert_eq!(
        refused,
        crate::paths::space_dir(&cwd).join("questions"),
        "a temp cwd with a fallback name writes the space dir, never the vault"
    );
    // A declared project id still takes the vault branch, unchanged.
    std::fs::create_dir_all(cwd.join(".fno")).unwrap();
    std::fs::write(cwd.join(".fno/config.toml"), "[project]\nid = \"fno\"\n").unwrap();
    let with_id = vault_dir_with_home(&cwd, Some(&base), "questions");
    assert_eq!(
        with_id,
        base.join("vault/internal/fno/questions"),
        "a declared project id keeps the vault branch"
    );
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn vault_cwd_resolves_to_owning_project_not_its_own_name() {
    let _lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("fno-escalation-vcwd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let vault = base.join("vault");
    for d in [
        "internal/fno",
        "internal/agents/0a1b2c3d",
        "internal/agents/fno",
    ] {
        std::fs::create_dir_all(vault.join(d)).unwrap();
    }
    std::os::unix::fs::symlink(vault.join("internal/fno"), vault.join("internal/footnote"))
        .unwrap();
    std::fs::create_dir_all(base.join(".fno")).unwrap();
    std::fs::write(
        base.join(".fno/config.toml"),
        "[obsidian]\nenabled = true\nvault = \"vault\"\n",
    )
    .unwrap();
    // The vault is a git repo with a remote, as the real one is: without
    // the vault branch the remote slug names it `vault`.
    for args in [
        &["init", "-q"][..],
        &["remote", "add", "origin", "git@github.com:x/vault.git"][..],
    ] {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(&vault)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success());
    }
    let questions = |cwd: &Path| vault_dir_with_home(cwd, Some(&base), "questions");
    let fno_dir = vault.join("internal/fno/questions");
    assert_eq!(questions(&vault.join("internal/fno")), fno_dir);
    assert_eq!(questions(&vault.join("internal/footnote")), fno_dir);
    assert_eq!(questions(&vault.join("internal/agents/fno")), fno_dir);
    // Agent session dirs and `internal/agents` itself own no project:
    // with no vault-level id the write leaves the vault.
    for cwd in [
        vault.join("internal/agents"),
        vault.join("internal/agents/0a1b2c3d"),
    ] {
        let got = questions(&cwd);
        assert!(
            !got.starts_with(vault.join("internal")),
            "{} must not write the vault: {}",
            cwd.display(),
            got.display()
        );
    }
    // A vault-level project id names the owner of those cwds.
    std::fs::create_dir_all(vault.join(".fno")).unwrap();
    std::fs::write(vault.join(".fno/config.toml"), "[project]\nid = \"fno\"\n").unwrap();
    assert_eq!(questions(&vault.join("internal/agents")), fno_dir);
    assert_eq!(questions(&vault.join("internal/agents/0a1b2c3d")), fno_dir);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_missing_folder_holds_no_notes_and_any_other_failure_stays_an_error() {
    let dir = std::env::temp_dir().join(format!("escalation-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(scan(&dir.join("absent")).unwrap().is_empty());
    std::fs::write(&dir, "a file, not a folder").unwrap();
    assert!(
        scan(&dir).is_err(),
        "a path that is not a folder still errors"
    );
    std::fs::remove_file(&dir).unwrap();
}
