use super::*;

fn denied(cmd: &str) -> String {
    decide(cmd).expect("expected a refusal")
}

fn allowed(cmd: &str) {
    assert!(decide(cmd).is_none(), "expected allow: {cmd}");
}

#[test]
fn bare_backlog_denies() {
    let r = denied("backlog task list");
    assert!(r.contains("fno backlog"), "names the remedy: {r}");
    assert!(r.contains("~/.bun/bin/backlog"), "names the impostor: {r}");
    denied("backlog init");
    // A chained, subshelled or wrapped bare call is still bare.
    denied("cd /tmp && backlog task list");
    denied("fno backlog get x; backlog task list");
    denied("(backlog task list)");
    denied("env backlog task list");
    denied("FOO=1 backlog task list");
    denied("if backlog init; then echo hi; fi");
    denied("while backlog task list; do :; done");
    // A later pipeline stage is still command position.
    denied("printf 'y\\n' | backlog init");
    denied("cat x | env backlog task list");
}

#[test]
fn prefixed_and_prose_backlog_allows() {
    allowed("fno backlog get x");
    allowed("echo backlog task list");
    allowed("rg backlog init");
    allowed("cat backlog.md");
    allowed("ls backlog");
}

#[test]
fn backlog_path_in_a_for_list_allows() {
    allowed("for p in cli/src/fno/backlog crates/fno-agents/src/backlog; do ls $p; done");
    allowed(
        "for p in \\\n  cli/src/fno/backlog \\\n  crates/fno-agents/src/backlog; do ls $p; done",
    );
    allowed("for p in a \\\n  backlog; do ls $p; done");
    denied("for p in a; do backlog init; done");
}
