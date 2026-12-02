use super::*;
use std::io::Write;

fn transcript_line(tool_use_id: &str, name: &str, result: Option<&str>) -> String {
    let mut lines = Vec::new();
    lines.push(
        json!({
            "message": {
                "content": [{"type": "tool_use", "id": tool_use_id, "name": name}]
            }
        })
        .to_string(),
    );
    if let Some(result) = result {
        lines.push(
            json!({
                "message": {
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": result,
                    }]
                }
            })
            .to_string(),
        );
    }
    lines.join("\n")
}

/// Like `transcript_line`, but the result row also carries the
/// structural `is_error` flag a real claude transcript always sets.
fn transcript_line_with_error(
    tool_use_id: &str,
    name: &str,
    result: &str,
    is_error: bool,
) -> String {
    let call = json!({
        "message": {
            "content": [{"type": "tool_use", "id": tool_use_id, "name": name}]
        }
    })
    .to_string();
    let outcome = json!({
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "is_error": is_error,
                "content": result,
            }]
        }
    })
    .to_string();
    format!("{call}\n{outcome}")
}

fn write_transcript(lines: &[String]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "{}", lines.join("\n")).unwrap();
    file
}

#[test]
fn counts_refusals_by_combined_bucket_regex() {
    let lines = vec![
        transcript_line("t1", "Bash", Some("Usage: fno backlog get <id>")),
        transcript_line("t2", "Bash", Some("all good, done")),
        transcript_line("t3", "Bash", Some("[fno recursive-grep guard] refused")),
    ];
    let file = write_transcript(&lines);
    let result = rate_from_text(
        "claude",
        &std::fs::read_to_string(file.path()).unwrap(),
        200,
        false,
    )
    .unwrap();
    assert_eq!(result["total"], 3);
    assert_eq!(result["refused"], 2);
    assert_eq!(result["window"], 3);
    assert!((result["rate"].as_f64().unwrap() - (2.0 / 3.0)).abs() < 1e-9);
    assert_eq!(result["load_discounted"], false);
    // The tool-activity fold shares this fixture: a claude pair counts one
    // call, the result's is_error flag grades the failure, appended bytes
    // parse once, a partial tail holds, and a shrunken file resets.
    use crate::tool_activity::ToolFold;
    let dir = std::env::temp_dir().join("fno-refusal-tool-claude");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fold.jsonl");
    std::fs::write(&path, transcript_line("t1", "Bash", None) + "\n").unwrap();
    let mut fold = ToolFold::default();
    fold.absorb(&path, "claude");
    assert_eq!(
        (fold.calls, fold.errors),
        (1, 0),
        "a call with no result never reads as failed"
    );
    let mut with_flag = serde_json::json!({
        "message": {"content": [
            {"type": "tool_use", "id": "t9", "name": "Bash"},
            {"type": "tool_result", "tool_use_id": "t9", "is_error": true, "content": "boom"}
        ]}
    })
    .to_string();
    with_flag.push('\n');
    let base = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, &(base.clone() + &with_flag)).unwrap();
    fold.absorb(&path, "claude");
    assert_eq!((fold.calls, fold.errors), (2, 1));
    let held = fold.offset;
    std::fs::write(&path, &(base + &with_flag + "{\"partial")).unwrap();
    fold.absorb(&path, "claude");
    assert_eq!(fold.offset, held, "a partial tail never parses half a row");
    std::fs::write(&path, "").unwrap();
    fold.absorb(&path, "claude");
    assert_eq!(
        (fold.calls, fold.errors, fold.offset),
        (0, 0, 0),
        "a rotated file resets the fold"
    );
}

/// A lead's own check-in read of its capacity line ("gate refused on
/// provider_cap") is a SUCCESSFUL Bash result reporting on a past gate
/// event, not a refusal of the read itself - the words are buried well
/// past the header lead, in a multi-line report. The same words as a
/// call's OWN short answer, though, must still count: `spawn-gate`
/// exits 0 even when its answer is a refusal, so `is_error: false`
/// alone can never clear a call either - only the header position does.
#[test]
fn is_error_false_clears_a_buried_refusal_but_not_the_calls_own_refusal_answer() {
    let checkin_report = "machine: beat 12 clean, context 42%, drift 1.2, tokens 128 out\n\
             telemetry: ok, queue depth 0, otel exporter healthy\n\
             board: open_prs 2, free_claim_no_driver 0, blocked 0, ready 4\n\
             capacity: footprint admit / gate refused on provider_cap, cpu pass";
    let lines = vec![transcript_line_with_error(
        "t1",
        "Bash",
        checkin_report,
        false,
    )];
    let file = write_transcript(&lines);
    let result = rate_from_text(
        "claude",
        &std::fs::read_to_string(file.path()).unwrap(),
        200,
        false,
    )
    .unwrap();
    assert_eq!(result["total"], 1);
    assert_eq!(
        result["refused"], 0,
        "a successful read is never refused by gate words buried past its header"
    );

    // spawn-gate's own answer IS a refusal, as its first words, despite
    // exiting 0 (is_error: false) by design - the header still catches it.
    let own_answer_line = vec![transcript_line_with_error(
        "t2",
        "Bash",
        "spawn-gate: refusing reserve w1: provider_cap already held",
        false,
    )];
    let own_answer_file = write_transcript(&own_answer_line);
    let own_answer_result = rate_from_text(
        "claude",
        &std::fs::read_to_string(own_answer_file.path()).unwrap(),
        200,
        false,
    )
    .unwrap();
    assert_eq!(
        own_answer_result["refused"], 1,
        "an exit-0 refusal answer still counts - is_error: false is not proof of a clean answer"
    );

    // The same words from an is_error: true call count too - the flag
    // alone is also sufficient, whatever the text says.
    let refused_line = vec![transcript_line_with_error("t3", "Bash", "boom", true)];
    let refused_file = write_transcript(&refused_line);
    let refused_result = rate_from_text(
        "claude",
        &std::fs::read_to_string(refused_file.path()).unwrap(),
        200,
        false,
    )
    .unwrap();
    assert_eq!(refused_result["refused"], 1);
}
