//! The pi hook payload: the claude-shaped JSON the extension
//! (`cli/src/fno/setup/assets/pi/footnote.ts`) builds from pi's extension
//! events. pi exposes no permission-prompt event; omp's tool_approval_requested
//! arrives as a Notification carrying the tool name and reason.

use super::HookEvent;
use serde_json::Value;

pub(crate) fn normalize(event: &str, payload: &Value) -> HookEvent {
    super::plugin_shaped("pi", event, payload)
}

/// Translate a pi tool_call payload (`{toolName, input, cwd, session_id}`,
/// sent by the extension) into the claude shape the pretool host's guards
/// read. pi names its shell `bash` and its file tools `edit`/`write` with
/// the path under `input.path` (the mapping the extension used to do in
/// TypeScript); every other tool rides verbatim, unjudged by name, so a
/// matcher can still select it.
pub fn to_claude_pretool(v: Value) -> Value {
    let Some(obj) = v.as_object() else {
        return Value::Null;
    };
    let name = obj.get("toolName").and_then(Value::as_str).unwrap_or("");
    let mut ti = match obj.get("input") {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if !ti.contains_key("file_path") {
        if let Some(p) = ti.get("path").and_then(Value::as_str) {
            ti.insert("file_path".to_string(), Value::String(p.to_string()));
        }
    }
    let tool = match name {
        "bash" => "Bash",
        "edit" => "Edit",
        "write" => "Write",
        other => other,
    };
    serde_json::json!({
        "tool_name": tool,
        "tool_input": Value::Object(ti),
        "session_id": obj.get("session_id").cloned().unwrap_or(Value::Null),
        "cwd": obj.get("cwd").cloned().unwrap_or(Value::Null),
    })
}

#[cfg(test)]
#[path = "pi_tests.rs"]
mod tests;
