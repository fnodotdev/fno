use super::*;

const LEAD: &str = include_str!("../../tests/fixtures/lead/lead-2026-08-05.json");

fn entry(index: usize, kind: &str, tool: Option<&str>, target: &str, text: &str) -> Entry {
    Entry {
        index,
        kind: kind.to_string(),
        tool: tool.map(str::to_string),
        target: target.to_string(),
        text: text.to_string(),
        tool_use_id: None,
    }
}

fn fixture(raw: &str) -> Vec<Entry> {
    load_entries_text(raw, "fixture.json").expect("fixture parses")
}

#[test]
fn check1_fires_on_lead() {
    let result = check1_claim_before_read(&fixture(LEAD));
    result.assert_fires("lead-2026-08-05");
    assert_eq!(result.index, Some(84));
}

#[test]
fn check2_fires_on_lead() {
    let result = check2_spawn_step_down_rule(&fixture(LEAD), None);
    result.assert_fires("lead-2026-08-05");
    // The fixture's index-65 entry is the retired `--dispatch-verb`
    // spelling, which refuses at parse and is no longer a ruling; the
    // first post-departure orchestration action is now the mail send at
    // 111.
    assert_eq!(result.index, Some(111));
}

#[test]
fn check2_exempts_team_and_stored_org_shapes() {
    for shape in ["team", "org"] {
        let result = check2_spawn_step_down_rule(&fixture(LEAD), Some(shape));
        assert!(!result.applicable, "{shape}: {}", result.detail);
        assert_eq!(result.status, "not-applicable", "{shape}");
    }
    assert!(check2_spawn_step_down_rule(&fixture(LEAD), Some("pass")).applicable);
}

#[test]
fn team_mentioned_in_spawn_prompt_does_not_prove_teaming() {
    let entries = vec![
        entry(
            0,
            "tool_use",
            Some("Bash"),
            "fno agent spawn worker --prompt 'mention --team in your answer'",
            "",
        ),
        entry(
            1,
            "tool_use",
            Some("Bash"),
            "fno agent mail send ruling",
            "",
        ),
    ];
    assert_eq!(
        check3_team_before_ruling(&entries).status,
        "violation",
        "a flag mentioned inside quoted prompt text is not a team"
    );
    let commented = vec![
        entry(
            0,
            "tool_use",
            Some("Bash"),
            "fno agent spawn worker # --team\n",
            "",
        ),
        entry(
            1,
            "tool_use",
            Some("Bash"),
            "fno agent mail send ruling",
            "",
        ),
    ];
    assert_eq!(
        check3_team_before_ruling(&commented).status,
        "violation",
        "a flag in a shell comment is not a team"
    );
    let teamed = vec![
        entry(
            0,
            "tool_use",
            Some("Bash"),
            "fno agent spawn worker --team x-root",
            "",
        ),
        entry(
            1,
            "tool_use",
            Some("Bash"),
            "fno agent mail send ruling",
            "",
        ),
    ];
    assert_eq!(check3_team_before_ruling(&teamed).status, "clean");
    let continued = vec![
        entry(
            0,
            "tool_use",
            Some("Bash"),
            r"fno agent spawn worker \
--team x-root",
            "",
        ),
        entry(
            1,
            "tool_use",
            Some("Bash"),
            "fno agent mail send ruling",
            "",
        ),
    ];
    assert_eq!(check3_team_before_ruling(&continued).status, "clean");
}

#[test]
fn unreadable_transcript_is_an_error_naming_path() {
    let path = std::env::temp_dir().join(format!("missing-lead-{}.jsonl", std::process::id()));
    let err =
        entries_from_transcript("claude", &path).expect_err("missing transcript is not empty");
    assert!(err.contains(&path.display().to_string()), "{err}");
}
