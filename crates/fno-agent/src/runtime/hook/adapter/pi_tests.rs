use super::*;
use serde_json::json;

/// The three shapes: bash/edit/write map with the path key promoted,
/// an unmapped tool rides verbatim (unjudged by name, matcher-judged),
/// and a non-object payload stays Null (the host allows).
#[test]
fn pi_tool_call_translates_to_the_claude_shape() {
    let bash = to_claude_pretool(json!({
        "toolName": "bash",
        "input": {"command": "ls"},
        "cwd": "/repo",
        "session_id": "s1",
    }));
    assert_eq!(bash.get("tool_name").and_then(Value::as_str), Some("Bash"));
    assert_eq!(
        bash.get("tool_input")
            .and_then(|t| t.get("command"))
            .and_then(Value::as_str),
        Some("ls")
    );
    assert_eq!(bash.get("cwd").and_then(Value::as_str), Some("/repo"));

    let write = to_claude_pretool(json!({
        "toolName": "write",
        "input": {"path": "/tmp/a.md", "content": "x"},
        "cwd": "/repo",
        "session_id": "s1",
    }));
    assert_eq!(
        write.get("tool_name").and_then(Value::as_str),
        Some("Write")
    );
    assert_eq!(
        write
            .pointer("/tool_input/file_path")
            .and_then(Value::as_str),
        Some("/tmp/a.md")
    );

    let other = to_claude_pretool(json!({
        "toolName": "NotebookEdit",
        "input": {"path": "a.ipynb"},
        "cwd": "/repo",
    }));
    assert_eq!(
        other.get("tool_name").and_then(Value::as_str),
        Some("NotebookEdit")
    );
    assert_eq!(
        other
            .pointer("/tool_input/file_path")
            .and_then(Value::as_str),
        Some("a.ipynb")
    );

    assert_eq!(to_claude_pretool(json!("not an object")), Value::Null);
}
