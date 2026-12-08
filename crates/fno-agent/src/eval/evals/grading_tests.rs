use super::*;

fn budget(max: i64) -> super::super::bank::GradeCheck {
    super::super::bank::GradeCheck {
        kind: "tool-budget".into(),
        command: None,
        expect: 0,
        path: None,
        pattern: None,
        max_tool_calls: Some(max),
        tests: None,
        rubric: None,
    }
}

fn tool_line(ids: &[&str]) -> String {
    let blocks: Vec<String> = ids
        .iter()
        .map(|i| format!(r#"{{"type":"tool_use","id":"{i}","name":"Bash","input":{{}}}}"#))
        .collect();
    format!(r#"{{"message":{{"content":[{}]}}}}"#, blocks.join(","))
}

fn dir_with(lines: &[String]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("s.jsonl"), lines.join("\n") + "\n").unwrap();
    d
}

#[test]
fn over_budget_fails_naming_count_and_budget() {
    let lines: Vec<String> = (0..91).map(|i| tool_line(&[&format!("t{i}")])).collect();
    let r = grade_tool_budget(&budget(40), dir_with(&lines).path());
    assert!(!r.passed);
    assert_eq!(r.detail, "tool-budget: 91 tool calls (max 40)");
}

fn exit_check(command: &str, expect: i64) -> super::super::bank::GradeCheck {
    super::super::bank::GradeCheck {
        kind: "exit".into(),
        command: Some(command.into()),
        expect,
        path: None,
        pattern: None,
        max_tool_calls: None,
        tests: None,
        rubric: None,
    }
}

#[test]
fn all_contracts_in_one_declaration() {
    exit_grader_sees_the_shared_cargo_target_dir();
    a_failing_exit_still_grades_failed_with_the_code();
    a_red_exit_retains_the_probe_output_tail();
    a_green_exit_keeps_today_s_detail_without_a_tail();
    a_probe_file_writing_red_grade_tails_the_file();
    a_timed_out_exit_retains_partial_output();
    a_cold_cache_names_itself_for_a_cargo_probe_only();
}

fn exit_grader_sees_the_shared_cargo_target_dir() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("target-env");
    let spaces = dir.path().join("spaces-env");
    let cmd = format!(
        r#"printf %s "$CARGO_TARGET_DIR" > '{}'; printf %s "$FNO_SPACES_DIR" > '{}'"#,
        out.display(),
        spaces.display()
    );
    let r = grade_exit(&exit_check(&cmd, 0), dir.path(), 30, None, None);
    assert!(r.passed, "{}", r.detail);
    let seen = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        seen,
        super::super::tests_grade::target_dir().to_string_lossy()
    );
    // The grader's spaces root is a throwaway pin that died with the grade.
    let pinned = std::fs::read_to_string(&spaces).unwrap();
    assert!(!pinned.is_empty() && !std::path::Path::new(&pinned).exists());
}

fn a_failing_exit_still_grades_failed_with_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let r = grade_exit(&exit_check("false", 0), dir.path(), 30, None, None);
    assert!(!r.passed);
    assert!(r.detail.contains("-> 1 (want 0)"), "{}", r.detail);
}

fn a_red_exit_retains_the_probe_output_tail() {
    let dir = tempfile::tempdir().unwrap();
    let r = grade_exit(
        &exit_check("echo out-line; echo err-line >&2; false", 0),
        dir.path(),
        30,
        None,
        None,
    );
    assert!(!r.passed);
    assert!(r.detail.contains("-> 1 (want 0)"), "{}", r.detail);
    assert!(r.detail.contains("tail:"), "{}", r.detail);
    assert!(r.detail.contains("out-line"), "{}", r.detail);
    assert!(r.detail.contains("err-line"), "{}", r.detail);
    assert!(!r.detail.contains('\n'), "{}", r.detail);
}

fn a_green_exit_keeps_today_s_detail_without_a_tail() {
    let dir = tempfile::tempdir().unwrap();
    let r = grade_exit(
        &exit_check("echo noisy; true", 0),
        dir.path(),
        30,
        None,
        None,
    );
    assert!(r.passed, "{}", r.detail);
    assert_eq!(r.detail, "exit: `echo noisy; true` -> 0 (want 0)");
}

fn a_probe_file_writing_red_grade_tails_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let cmd = r#"printf 'from-file' >> "$FNO_EVALS_PROBE_OUT"; false"#;
    let r = grade_exit(&exit_check(cmd, 0), dir.path(), 30, None, None);
    assert!(!r.passed);
    assert!(r.detail.contains("from-file"), "{}", r.detail);
}

fn a_timed_out_exit_retains_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let r = grade_exit(
        &exit_check("echo partial-out; sleep 30", 0),
        dir.path(),
        2,
        None,
        None,
    );
    assert!(!r.passed);
    assert!(r.detail.contains("timed out after 2s"), "{}", r.detail);
    assert!(r.detail.contains("partial-out"), "{}", r.detail);
}

fn a_cold_cache_names_itself_for_a_cargo_probe_only() {
    let dir = tempfile::tempdir().unwrap();
    assert!(cold_cache_note("cargo run -q", dir.path()).contains("cold cargo cache"));
    assert!(cold_cache_note("cargo run -q", &dir.path().join("absent")).contains("cold"));
    assert_eq!(cold_cache_note("sleep 30", dir.path()), "");
    std::fs::write(dir.path().join("deps"), "x").unwrap();
    assert_eq!(cold_cache_note("cargo run -q", dir.path()), "");
}

fn rubric_check(hurdle_first: bool) -> super::super::bank::GradeCheck {
    let tag = |hurdle: bool| {
        if hurdle {
            super::super::bank::RubricTag::Hurdle
        } else {
            super::super::bank::RubricTag::Principle
        }
    };
    super::super::bank::GradeCheck {
        kind: "rubric".into(),
        command: None,
        expect: 0,
        path: Some("w.md".into()),
        pattern: None,
        max_tool_calls: None,
        tests: None,
        rubric: Some(super::super::bank::RubricSpec {
            path: Some("w.md".into()),
            diff: false,
            criteria: vec![
                super::super::bank::RubricCriterion {
                    id: "stays-rust".into(),
                    text: "names a crates/ path".into(),
                    tag: tag(hurdle_first),
                },
                super::super::bank::RubricCriterion {
                    id: "concise".into(),
                    text: "one line of reason".into(),
                    tag: tag(!hurdle_first),
                },
            ],
        }),
    }
}

struct FakeJudge {
    hurdle_passes: bool,
    principle_passes: bool,
    fault: Option<String>,
}

impl super::super::rubric::Judge for FakeJudge {
    fn panel(
        &self,
        ask: &super::super::rubric::RubricAsk,
    ) -> Vec<super::super::rubric::LaneVerdict> {
        let cell = |lane: &str, passed: bool| super::super::rubric::LaneVerdict {
            lane: lane.into(),
            passed,
            fault: None,
        };
        if let Some(why) = &self.fault {
            return vec![
                cell("zai", true),
                super::super::rubric::LaneVerdict {
                    lane: "codex".into(),
                    passed: false,
                    fault: Some(why.clone()),
                },
            ];
        }
        let zai_passes = match ask.criterion.tag {
            super::super::bank::RubricTag::Hurdle => self.hurdle_passes,
            super::super::bank::RubricTag::Principle => self.principle_passes,
        };
        vec![cell("zai", zai_passes), cell("codex", true)]
    }
}

#[test]
fn principles_only_lower_the_rate_and_a_judge_fault_reads_missing_never_pass() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.md"), "action: crates/x\n").unwrap();
    // A failing principle drops one cell: 3 of 4 clean cells pass.
    let judge = FakeJudge {
        hurdle_passes: true,
        principle_passes: false,
        fault: None,
    };
    let r = grade_rubric(
        &rubric_check(false),
        dir.path(),
        None,
        Some("prompt"),
        Some(&judge),
    );
    assert!(r.passed, "{}", r.detail);
    assert!(r.detail.contains("cells 3/4"), "{}", r.detail);
    // AC2-EDGE: a faulting judge is a missing result, never a pass.
    let judge = FakeJudge {
        hurdle_passes: true,
        principle_passes: true,
        fault: Some("timed out".into()),
    };
    let r = grade_rubric(
        &rubric_check(false),
        dir.path(),
        None,
        Some("prompt"),
        Some(&judge),
    );
    assert!(
        !r.passed && r.detail.contains("missing result"),
        "{}",
        r.detail
    );
}
