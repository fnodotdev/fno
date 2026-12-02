use super::super::lead_guard_wire::{deny_text, transcript_is_open_spawn};
use super::*;

fn targets(cmd: &str) -> Vec<String> {
    write_targets(cmd)
}

#[test]
fn redirects_bind_targets() {
    assert_eq!(targets("echo hi > /tmp/a"), vec!["/tmp/a"]);
    assert_eq!(targets("echo hi >> /tmp/a"), vec!["/tmp/a"]);
    assert_eq!(targets("cmd 2> /tmp/err"), vec!["/tmp/err"]);
    assert_eq!(targets("cmd &> /tmp/both"), vec!["/tmp/both"]);
    assert_eq!(targets("cmd &>/tmp/both"), vec!["/tmp/both"]);
    assert_eq!(targets("cmd >& /tmp/both"), vec!["/tmp/both"]);
    assert_eq!(targets("cmd >| /tmp/a"), vec!["/tmp/a"]);
    assert_eq!(targets("cmd >! /tmp/a"), vec!["/tmp/a"]);
    assert_eq!(targets("cmd 2>&1; echo x > /tmp/a"), vec!["/tmp/a"]);
    assert!(targets("echo hi").is_empty(), "no redirect binds nothing");
    assert!(
        targets("cmd 2>&1 | tee").is_empty(),
        "fd dup is not a write"
    );
    // A dup inside a command substitution: `lex` glues the closers
    // into the word while `$( ` is open, so `1)` must still read as fd.
    assert!(
        targets("N=$(cmd 2>&1)").is_empty(),
        "subst dup is not a write"
    );
    assert!(
        targets("N=`cmd 2>&1`").is_empty(),
        "backtick dup is not a write"
    );
    assert!(
        targets("N=$(a $(b 2>&1))").is_empty(),
        "nested subst dup is not a write"
    );
    assert!(
        targets("N=$(cmd >&2)").is_empty(),
        "reversed dup is not a write"
    );
    assert_eq!(
        targets("X=$(cmd > out.txt)"),
        vec!["out.txt"],
        "a real write inside a substitution still binds"
    );
    assert_eq!(
        targets("N=$(cmd | tee out.txt)"),
        vec!["out.txt"],
        "tee inside a substitution still binds"
    );
    assert_eq!(
        targets("printf x > '1)'"),
        vec!["1)"],
        "a quoted literal closer is part of the path"
    );
    // Quoted "a > b" is one word, not an operator.
    assert!(targets("echo \"a > b\"").is_empty());
}

fn spawn_line(id: &str, name: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"{name}","input":{{}}}}]}}}}"#
    )
}

// (e) A tail that is not valid UTF-8 is unreadable evidence: fail closed
// the way the deleted private leg did, never a repaired guess.
#[test]
fn corrupt_tail_fails_closed() {
    let dir = std::env::temp_dir().join(format!("kgd-spawn-corrupt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.jsonl");
    let mut body = spawn_line("t1", "Task").into_bytes();
    body.push(0xFF);
    std::fs::write(&path, body).unwrap();
    assert!(!transcript_is_open_spawn(&path.to_string_lossy()));
}

/// Fixture: a repo checkout plus a vault OUTSIDE it; the internal
/// symlink is what a vault-backed checkout looks like on disk.
struct Roots {
    base: PathBuf,
    repo: PathBuf,
}

fn roots(tag: &str) -> Roots {
    let base = std::env::temp_dir().join(format!("kgd-{tag}-{}", std::process::id()));
    Roots {
        repo: base.join("repo"),
        base,
    }
}

fn allowed(r: &Roots, target: &Path) -> bool {
    !write_denied(&target.to_string_lossy(), &r.base, &r.repo, &[])
}

#[test]
fn source_write_is_denied() {
    // Required test 2: the guard exists to stop a lead writing SOURCE.
    let r = roots("source");
    assert!(!allowed(&r, &r.repo.join("cli/src/fno/anything.py")));
    assert!(!allowed(&r, &r.repo.join("crates/fno-agent/src/lib.rs")));
    // Required test 4 folded in (no vault configured anywhere): the
    // predicate only knows the repo root, so with `&[]` anything
    // outside the repo allows.
    assert!(allowed(&r, &r.base.join("anywhere/else/foo.md")));
    let _ = std::fs::remove_dir_all(&r.base);
}

#[test]
fn refusal_names_the_rule_in_two_lines() {
    let text = deny_text("cli/src/fno/x.py", Path::new("/repo"));
    assert_eq!(text.lines().count(), 2, "two lines: {text:?}");
    assert!(text.contains("operates the machine and does not author it"));
    assert!(text.contains("fno config plugin install"));
    assert!(text.contains("Delegate the edit or escalate"));
    assert!(text.contains("config.lead.write_roots"));
}

#[test]
fn listed_write_root_allows_its_subtree_only() {
    // An operator-named root allows its realpath subtree and nothing
    // else: docs allows docs/guide.md, not docsx/ and not cli/src.
    let r = roots("writeroots");
    let _ = std::fs::create_dir_all(r.repo.join("docs"));
    let listed = write_roots(
        Some(toml::Value::Array(vec![toml::Value::from("docs")])),
        &r.repo,
    );
    assert!(!write_denied(
        &r.repo.join("docs/guide.md").to_string_lossy(),
        &r.base,
        &r.repo,
        &listed
    ));
    assert!(write_denied(
        &r.repo.join("docs/guide.md").to_string_lossy(),
        &r.base,
        &r.repo,
        &[]
    ));
    assert!(write_denied(
        &r.repo.join("docsx/guide.md").to_string_lossy(),
        &r.base,
        &r.repo,
        &listed
    ));
    assert!(write_denied(
        &r.repo.join("cli/src/fno/x.py").to_string_lossy(),
        &r.base,
        &r.repo,
        &listed
    ));
    assert!(allowed(&r, &r.base.join("elsewhere/x.md")));
    let _ = std::fs::remove_dir_all(&r.base);
}
