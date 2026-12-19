use super::*;
use std::cell::RefCell;

fn ok(stdout: &str) -> Option<Run> {
    Some(Run {
        ok: true,
        code: Some(0),
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

#[test]
fn only_a_default_based_pr_gets_the_status_posted() {
    let dir = tempfile::tempdir().unwrap();
    for (base, posts) in [("main", true), ("feature/parent", false)] {
        let calls = RefCell::new(Vec::<String>::new());
        let run = |args: &[&str], _: &Path| {
            let line = args.join(" ");
            calls.borrow_mut().push(line.clone());
            if line.starts_with("git remote get-url") {
                ok("git@github.com:acme/repo.git\n")
            } else if line == "gh api repos/acme/repo" {
                ok(r#"{"default_branch":"main"}"#)
            } else if line.contains("/pulls?state=open&head=acme:feat") {
                ok(&format!(
                    r#"[{{"head":{{"ref":"feat"}},"base":{{"ref":"{base}"}}}}]"#
                ))
            } else {
                ok("{}")
            }
        };
        assert_eq!(
            stamp_pushed(dir.path(), "feat", "abc123", &run),
            posts,
            "{base}"
        );
        let posted = calls.borrow().iter().any(|c| {
            c.contains("POST repos/acme/repo/statuses/abc123")
                && c.contains("context=stacked-base-guard")
        });
        assert_eq!(posted, posts, "{base}: {:?}", calls.borrow());
    }
}
