use super::super::fake::{bash, Fake};
use super::super::{judge_verdict, Ctx, Verdict};
use super::*;

fn ctx<'a>(dir: &std::path::Path, fake: &'a Fake) -> Ctx<'a> {
    Ctx {
        home: dir.join("home"),
        cwd: dir.to_path_buf(),
        probes: fake,
    }
}

#[test]
fn pr_create_on_a_node_branch_notices_a_missing_closure_marker() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake {
        branch: Some("feature/x-aaaa-port".into()),
        node_ids: vec!["x-aaaa".into()],
        ..Fake::default()
    };
    let c = ctx(dir.path(), &fake);
    let verdict = |cmd: &str| judge_verdict(&bash(cmd), &c);
    // A notice, never a refusal (the 2026-11-07 guard-purge ruling): the merge gate
    // still reds the PR.
    match verdict("gh pr create --title t --body \"$BODY\"") {
        Verdict::Warn(notice) => {
            assert!(
                notice.contains("x-aaaa") && notice.contains("FNO_PR_CLOSURE_OK=1"),
                "{notice}"
            );
        }
        other => panic!("expected a notice, got {other:?}"),
    }
    assert!(matches!(
        verdict("FNO_PR_CLOSURE_OK=1 gh pr create -t t"),
        Verdict::Allow
    ));
    assert!(matches!(
        verdict("gh pr create -t t --body \"Fixes x-aaaa\""),
        Verdict::Allow
    ));
    assert!(matches!(
        verdict("gh pr create -t t --body \"Fixes x-2 (x-c99b)\""),
        Verdict::Allow
    ));
    assert!(matches!(
        verdict("gh pr create -t t --body \"FNO_PR_CLOSURE_OK=1\""),
        Verdict::Warn(_)
    ));
    // A body file is judged on its own trailer; a missing one allows.
    std::fs::write(dir.path().join("body.md"), "no trailer").unwrap();
    match verdict("gh pr create -t t --body-file body.md") {
        Verdict::Warn(notice) => {
            assert!(notice.contains("the body file body.md exists"), "{notice}");
        }
        other => panic!("expected a notice, got {other:?}"),
    }
    std::fs::write(dir.path().join("ok.md"), "Fixes x-aaaa\n").unwrap();
    assert!(matches!(
        verdict("gh pr create -t t --body-file ok.md"),
        Verdict::Allow
    ));
    assert!(matches!(
        verdict("gh pr create -t t -F missing.md"),
        Verdict::Allow
    ));
    // A file another segment writes first is not judged stale.
    assert!(matches!(
        verdict("printf x > body.md && gh pr create -t t -F body.md"),
        Verdict::Allow
    ));
}

#[test]
fn pr_create_on_a_branch_naming_no_node_is_not_gated() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake {
        branch: Some("chore/docs".into()),
        ..Fake::default()
    };
    assert!(matches!(
        judge_verdict(&bash("gh pr create -t t"), &ctx(dir.path(), &fake)),
        Verdict::Allow
    ));
    assert_eq!(normpath("./a//b/../c"), "a/c");
}
