use super::{
    owed_and_next, plan_line, refused_lines, tests_line, NodeRow, PlanRead, RowRead, Start, Unread,
};

fn row(status: &str, pr: Option<i64>) -> RowRead {
    Ok(Some(NodeRow {
        status: Some(status.into()),
        pr_number: pr,
        ..NodeRow::default()
    }))
}

fn plan(rung: &'static str, body: &str) -> PlanRead {
    PlanRead::Bound {
        path: "plans/a.md".into(),
        text: format!("---\ncreated: 2026-12-24\n---\n# Plan\n{body}"),
        rung,
    }
}

/// One row per way a start can go. The wanted parts are what a session acts
/// on, so each row names both lines.
#[test]
fn each_start_says_what_is_owed_and_one_next_action() {
    const DONE_PREMISES: &str = "## Premises\n- CONFIRMED: a\n";
    let measured = || plan("ready", DONE_PREMISES);
    let open = plan(
        "ready",
        "## Premises\n- a\n## Unknowns\n- [ ] one\n- [ ] two\n",
    );
    let ready = || row("ready", None);
    let on = |row: RowRead, plan: PlanRead| (row, plan, true, false);
    let rows: Vec<(&str, (RowRead, PlanRead, bool, bool), &str, &str)> = vec![
        (
            "fresh start",
            on(ready(), plan("ready", "")),
            "premise verdicts; a PR",
            "fno:verify-footnotes",
        ),
        (
            "bound plan, measured",
            on(ready(), measured()),
            "a PR with CI green",
            "build: ",
        ),
        (
            "open unknowns",
            on(ready(), open),
            "2 open unknowns in the plan; a PR",
            "settle the open unknowns",
        ),
        (
            "design plan",
            on(ready(), plan("design", DONE_PREMISES)),
            "a ready plan; a PR",
            "fno:blueprint skill on plans/a.md",
        ),
        (
            "no plan",
            on(ready(), PlanRead::Absent),
            "a PR",
            "references/init-state.md",
        ),
        (
            "stale boundary",
            (ready(), measured(), true, true),
            "Step 0; a PR",
            "do Step 0",
        ),
        (
            "successor on an open PR",
            on(row("in_review", Some(7)), measured()),
            "at the head of PR #7",
            "fno do pr status 7",
        ),
        (
            "no live session here",
            (ready(), measured(), false, false),
            "a PR",
            "run `fno do target start x-aaaa`",
        ),
        (
            "done node",
            on(row("done", Some(7)), measured()),
            "nothing",
            "stop",
        ),
        (
            "unreadable graph",
            on(Err(Unread("locked".into())), measured()),
            "unknown | resolve: `fno backlog get x-aaaa`",
            "fno backlog get",
        ),
        (
            "unreadable plan",
            on(ready(), PlanRead::Unreadable("gone".into())),
            "unknown plan gaps",
            "find the bound plan",
        ),
    ];
    for (name, (row, plan, held, stale), owed, next) in rows {
        let start = Start {
            node: Some("x-aaaa"),
            row: &row,
            plan: &plan,
            held,
            advisory: false,
            stale,
        };
        let got = owed_and_next(&start);
        assert!(got.0.contains(owed), "{name}: owed {:?}", got.0);
        assert!(got.1.contains(next), "{name}: next {:?}", got.1);
        let advisory = owed_and_next(&Start {
            advisory: true,
            ..start
        });
        assert!(!advisory.0.contains("PR"), "{name}: {:?}", advisory.0);
    }
}

#[test]
fn a_refused_start_keeps_the_next_step_the_refusal_names() {
    assert!(refused_lines("held by a live session").contains("\nnext: do what the refusal says"));
    let named = refused_lines("next: fno do target start x-aaaa");
    assert_eq!(named, "owed: unknown until a start succeeds");
}

#[test]
fn the_tests_line_follows_the_cargo_wrapper_and_the_plan_line_names_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
    assert_eq!(tests_line(dir.path()), "cargo test");
    std::fs::create_dir(dir.path().join(".cargo")).unwrap();
    let wrapper = "[build]\nrustc-wrapper = \"scripts/lib/cargo-rustc-wrapper.sh\"\n";
    std::fs::write(dir.path().join(".cargo/config.toml"), wrapper).unwrap();
    assert!(tests_line(dir.path()).starts_with("cargo test in CI only"));

    let bound = plan("ready", "edit `src/a.rs`\n");
    let line = plan_line(&bound, dir.path());
    assert_eq!(
        line,
        "plans/a.md (status: ready); 1 paths: 0 present, 1 stale-reference"
    );
}
