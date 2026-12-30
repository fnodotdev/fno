use super::{
    names_a_file, owed_and_next, path_line, plan_line, refused_lines, tests_line, NodeRow,
    PlanRead, RowRead, Start, Unread,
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
            special_mode: false,
            sized_up: false,
            takeover: false,
            names_a_file: false,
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

/// The short path needs every fact. Each row breaks one, and the receipt names
/// it. A row that cannot be read is a reason too.
#[test]
fn only_a_small_and_fully_specified_node_takes_the_short_path() {
    let node = |edit: fn(&mut NodeRow)| -> RowRead {
        let mut row = NodeRow {
            status: Some("in_progress".into()),
            size: Some("S".into()),
            difficulty: Some("low".into()),
            done_means: Some("the command prints the count".into()),
            ..NodeRow::default()
        };
        edit(&mut row);
        Ok(Some(row))
    };
    let same = || node(|_| ());
    let ready = || plan("ready", "## Premises\n- a\n");
    let start = |row: &RowRead, plan: &PlanRead, edit: fn(&mut Start)| {
        let mut start = Start {
            node: Some("x-aaaa"),
            row,
            plan,
            held: true,
            advisory: false,
            stale: false,
            special_mode: false,
            sized_up: false,
            takeover: false,
            names_a_file: true,
        };
        edit(&mut start);
        (path_line(&start), owed_and_next(&start).1)
    };

    assert!(start(&same(), &ready(), |_| ()).0.starts_with("small: "));
    let (path, next) = start(&same(), &PlanRead::Absent, |_| ());
    assert!(path.contains("references/small-path.md"), "{path}");
    assert!(next.contains("fno backlog note x-aaaa"), "{next}");

    let dir = tempfile::tempdir().unwrap();
    let waves = dir.path().join("waves.md");
    let text = "---\ncreated: 2026-12-24\n---\n## Premises\n- a\n## Execution Strategy\n\
```yaml\nexecution_mode: sequential\nwaves:\n  - wave: 1\n    tasks: ['1.1']\n  - wave: 2\n    \
tasks: ['2.1']\ntasks:\n  - id: '1.1'\n    title: a\n  - id: '2.1'\n    title: b\n```\n";
    std::fs::write(&waves, text).unwrap();
    assert_eq!(crate::wave::declared_wave_count(&waves), Some(2));
    let two_waves = PlanRead::Bound {
        path: waves.to_string_lossy().into_owned(),
        text: text.into(),
        rung: "ready",
    };

    let unread: RowRead = Err(Unread("locked".into()));
    let rows: Vec<(&str, RowRead, PlanRead)> = vec![
        ("could not be read", unread, ready()),
        ("size is not S", node(|r| r.size = None), ready()),
        (
            "size is not S",
            node(|r| r.size = Some("M".into())),
            ready(),
        ),
        (
            "difficulty is high",
            node(|r| r.difficulty = Some("high".into())),
            ready(),
        ),
        ("PR #7", node(|r| r.pr_number = Some(7)), ready()),
        (
            "no acceptance criteria",
            node(|r| r.done_means = Some(" ".into())),
            ready(),
        ),
        (
            "plan could not be read",
            same(),
            PlanRead::Unreadable("gone".into()),
        ),
        ("plan is not ready", same(), plan("design", "")),
        ("more than one wave", same(), two_waves),
        (
            "waves could not be read",
            same(),
            plan("ready", "## Execution Strategy\n```yaml\nwaves: [\n```\n"),
        ),
        (
            "open unknowns",
            same(),
            plan("ready", "## Unknowns\n- [ ] one\n"),
        ),
    ];
    for (reason, row, plan) in &rows {
        let (path, _) = start(row, plan, |_| ());
        assert!(path.starts_with("full, because "), "{reason}: {path}");
        assert!(path.contains(reason), "{reason}: {path}");
    }
    let edits: [(&str, fn(&mut Start)); 6] = [
        ("does not hold", |s| s.held = false),
        ("sized above S", |s| s.sized_up = true),
        ("run mode", |s| s.special_mode = true),
        ("blocker landed", |s| s.stale = true),
        ("another session", |s| s.takeover = true),
        ("no file", |s| s.names_a_file = false),
    ];
    for (reason, edit) in edits {
        // With no plan, the full path sends the session to the full reference.
        let (path, next) = start(&same(), &PlanRead::Absent, edit);
        assert!(path.starts_with("full, because "), "{reason}: {path}");
        assert!(path.contains(reason), "{reason}: {path}");
        assert!(!next.contains("backlog note"), "{reason}: {next}");
    }

    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.rs"), "").unwrap();
    assert!(names_a_file("Fix src/a.rs:12, e.g. the loop.", dir.path()));
    assert!(names_a_file("edit `src/a.rs`.", dir.path()));
    assert!(!names_a_file("edit src/gone.rs or v0.0.23", dir.path()));
}
