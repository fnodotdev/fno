//! The inline slot-lane vocabulary and the one check on a lane entry. The
//! spawn walk (`fno agent spawn`) and the config door (`fno config set`) both
//! call [`lane_fault`], so the two refuse the same lane with the same line.
//!
//! Lane fields are closed: every field has resolver code behind it.
//! `provider` becomes the harness, [`PASSTHROUGH`] fields skip ranking, `args`
//! is a validated string list, and `utc_hours` gates the lane on a UTC hour
//! window. Slot commands are the open surface instead.

use serde_json::Value;

/// Every field an inline lane table may carry.
pub const FIELDS: [&str; 11] = [
    "provider",
    "model",
    "effort",
    "substrate",
    "as",
    "permission_mode",
    "route",
    "account",
    "pane_group",
    "args",
    "utc_hours",
];

/// Lane fields that pass to the launch verbatim and never rank the lane.
pub const PASSTHROUGH: [&str; 5] = ["substrate", "as", "permission_mode", "pane_group", "args"];

/// `H-H` with `0 <= H <= 23` and start != end; the lane's UTC window.
pub fn parse_utc_hours(spec: &str) -> Option<(u8, u8)> {
    let (a, b) = spec.split_once('-')?;
    let hour = |s: &str| s.trim().parse::<u8>().ok().filter(|h| *h <= 23);
    let start = hour(a)?;
    let end = hour(b)?;
    (start != end).then_some((start, end))
}

/// A lane entry's fault as the config-terminal line `slot=config <rung> <why>`,
/// or `None` when the entry is a lane. `rung` is the entry's config path, for
/// example `agents.profiles.target.lanes[0]`.
pub fn lane_fault(rung: &str, raw: &Value) -> Option<String> {
    let fault = |why: String| Some(format!("slot=config {rung} {why}"));
    match raw {
        Value::String(name) if name.trim().is_empty() => fault("is an empty lane name".into()),
        Value::String(_) => None,
        Value::Object(table) => {
            if let Some(first) = table.keys().find(|k| !FIELDS.contains(&k.as_str())) {
                return fault(format!("has unknown field '{first}'"));
            }
            for (k, v) in table {
                if k == "args" {
                    match v.as_array() {
                        Some(items) if !items.is_empty() && items.iter().all(Value::is_string) => {}
                        _ => {
                            return fault(format!(
                                ".args must be a non-empty list of strings; got {v}"
                            ))
                        }
                    }
                    continue;
                }
                if !v.is_string() {
                    return fault(format!(".{k} must be a string; got {v}"));
                }
                if k == "utc_hours" && v.as_str().and_then(parse_utc_hours).is_none() {
                    return fault(format!(
                        ".utc_hours must be H-H with 0 <= H <= 23 and start != end; got {v}"
                    ));
                }
            }
            let carries_a_field = table
                .iter()
                .any(|(k, v)| k == "args" || v.as_str().is_some_and(|s| !s.trim().is_empty()));
            if carries_a_field {
                None
            } else {
                fault("is empty".into())
            }
        }
        _ => fault("must be a table or a [[routing.models]] row name".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_lane_carries_only_the_closed_fields() {
        let rung = "agents.profiles.target.lanes[0]";
        assert_eq!(
            lane_fault(rung, &json!({"provider": "claude", "route": "a/b"})),
            None
        );
        assert_eq!(
            lane_fault(rung, &json!({"name": "x", "provider": "claude"})).as_deref(),
            Some("slot=config agents.profiles.target.lanes[0] has unknown field 'name'")
        );
        for bad in [json!({}), json!({"model": " "}), json!(""), json!(3)] {
            assert!(lane_fault(rung, &bad).is_some(), "{bad}");
        }
        assert!(lane_fault(rung, &json!({"utc_hours": "5-5"})).is_some());
        assert!(lane_fault(rung, &json!({"args": []})).is_some());
        assert_eq!(lane_fault(rung, &json!("claude-sonnet-5-5")), None);
    }
}
