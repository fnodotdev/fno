//! The worker-count caps `fno agent admit status` reports: one row per limit
//! with the config key that set it, the cap that binds now, and the plain
//! sentence a person reads first.

use std::path::Path;

use serde_json::{json, Value};

use crate::agents_config;

const LEARNED_KEY: &str = "agents.capacity (learned cap below agents.max_live)";
const TERRITORY_KEY: &str = "agents.max_live_per_territory";
const OPEN_PR_SCOPE: &str = "new target workers";
const COUNT_ROWS: [&str; 3] = ["provider-lane", "fleet-rows", "territory"];
const MACHINE_REASONS: [&str; 5] = [
    "ram_floor",
    "swap_pressure",
    "disk_floor",
    "fleet_cpu_share",
    "machine-runaway",
];

/// Added to the human output: a frozen build is not a worker limit.
pub(crate) const FREEZE_NOTE: &str =
    "build.agent_freeze stops agents from compiling and is no worker limit.";

fn leading_uint(text: &str) -> Option<u64> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn text<'a>(row: &'a Value, field: &str) -> &'a str {
    row.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn count_row(name: &str, measured: String, cap: u32, key: String) -> Value {
    let used = leading_uint(&measured).unwrap_or(0);
    json!({
        "name": name,
        "measured": measured,
        "threshold": cap.to_string(),
        "verdict": if used >= u64::from(cap) { "refuse" } else { "pass" },
        "key": key,
    })
}

fn territory_cap_rows(cwd: &Path, registry_path: &Path) -> Vec<Value> {
    let default_cap = agents_config::territory_max_live(cwd);
    let mut rows: Vec<Value> = crate::territory::territory_rows(cwd, registry_path)
        .iter()
        .filter_map(|row| {
            let scope = text(row, "scope");
            if text(row, "membership") != "ok" {
                return Some(json!({
                    "name": "territory",
                    "measured": "unknown",
                    "threshold": row.get("cap").and_then(Value::as_u64).unwrap_or(u64::from(default_cap)).to_string(),
                    "verdict": "unknown",
                    "key": TERRITORY_KEY,
                    "scope": if scope.is_empty() { "territories" } else { scope },
                    "note": text(row, "reason"),
                }));
            }
            let live = row.get("live").and_then(Value::as_u64).filter(|n| *n > 0)?;
            let key = match agents_config::territory_cap_override(cwd, scope) {
                Some(_) => format!("agents.territory_caps.{scope}"),
                None => TERRITORY_KEY.to_string(),
            };
            let cap = row
                .get("cap")
                .and_then(Value::as_u64)
                .and_then(|c| u32::try_from(c).ok())
                .unwrap_or(default_cap);
            let mut row = count_row("territory", format!("{live} ({scope})"), cap, key);
            row["scope"] = json!(scope);
            Some(row)
        })
        .collect();
    if rows.is_empty() {
        let mut row = count_row("territory", "0".into(), default_cap, TERRITORY_KEY.into());
        row["scope"] = json!("territories");
        rows.push(row);
    }
    rows
}

fn blueprint_row(cwd: &Path, answer: &Value) -> Value {
    let live = answer
        .get("slot_rows")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|r| text(r, "kind") == "registry")
                .filter(|r| crate::naming::is_blueprint_name(text(r, "name")))
                .count()
        })
        .unwrap_or(0);
    let mut row = count_row(
        "blueprint",
        live.to_string(),
        agents_config::blueprint_max_live(cwd),
        "agents.profiles.blueprint.max_live".into(),
    );
    row["scope"] = json!("blueprint");
    row["note"] = json!("limits blueprint spawns only");
    row
}

fn open_pr_row(cwd: &Path) -> Value {
    let cap = agents_config::max_open_prs(cwd);
    let key = "agents.max_open_prs";
    if cap == 0 {
        return json!({
            "name": "open-prs", "measured": "not read", "threshold": "disabled",
            "verdict": "pass", "key": key, "scope": OPEN_PR_SCOPE,
            "note": "0 disables; limits new target seats only",
        });
    }
    let Some(open) = crate::spawn_gate_open_prs::open_pr_count(cwd) else {
        return json!({
            "name": "open-prs", "measured": "unreadable", "threshold": cap.to_string(),
            "verdict": "unknown", "key": key, "scope": OPEN_PR_SCOPE,
            "note": "limits new target seats only",
        });
    };
    let mut row = count_row("open-prs", open.to_string(), cap, key.into());
    // The gate holds a seat only once the count is ABOVE the cap.
    row["verdict"] = json!(if open > cap as usize {
        "refuse"
    } else {
        "pass"
    });
    row["left"] = json!((u64::from(cap) + 1).saturating_sub(open as u64));
    row["scope"] = json!(OPEN_PR_SCOPE);
    row["note"] = json!("limits new target seats only");
    row
}

/// Name the learned cap when it sits below the user's ceiling.
fn relabel_learned(rows: &mut [Value], ceiling: u64) {
    for row in rows.iter_mut().filter(|r| text(r, "name") == "fleet-rows") {
        if leading_uint(text(row, "threshold")).is_some_and(|cap| cap < ceiling) {
            row["key"] = json!(LEARNED_KEY);
        }
    }
}

/// `used`, `cap` and `left` for every count row that has a numeric cap.
fn annotate(rows: &mut [Value]) {
    for row in rows.iter_mut() {
        let name = text(row, "name");
        if !COUNT_ROWS.contains(&name) && name != "blueprint" && name != "open-prs" {
            continue;
        }
        let (Some(used), Some(cap)) = (
            leading_uint(text(row, "measured")),
            leading_uint(text(row, "threshold")),
        ) else {
            continue;
        };
        if name == "provider-lane" {
            let provider = text(row, "measured")
                .split_once('(')
                .map(|(_, rest)| rest.trim_end_matches(')').to_string())
                .unwrap_or_default();
            row["scope"] = json!(provider);
        }
        row["used"] = json!(used);
        row["cap"] = json!(cap);
        if row.get("left").is_none() {
            row["left"] = json!(cap.saturating_sub(used));
        }
    }
}

/// The row that limits every worker: `fleet-rows`, the user's `max_live` or the
/// learned cap under it. Every other row names a scope and limits only the
/// workers in it, so it never answers for all of them.
fn binding_of(rows: &[Value]) -> Value {
    let fleet = rows
        .iter()
        .find(|r| text(r, "name") == "fleet-rows")
        .and_then(|r| Some((r.get("left")?.as_u64()?, r)));
    match fleet {
        Some((left, row)) => json!({
            "name": text(row, "name"),
            "key": text(row, "key"),
            "threshold": text(row, "threshold"),
            "measured": text(row, "measured"),
            "headroom": left,
        }),
        None => Value::Null,
    }
}

/// The probe answer plus every worker-count cap row and the binding one.
pub(crate) fn enrich(cwd: &Path, registry_path: &Path, mut answer: Value) -> Value {
    let mut rows = match answer.get_mut("rows").map(Value::take) {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    };
    relabel_learned(&mut rows, u64::from(agents_config::max_live(cwd)));
    if answer.get("slot_rows").is_some() {
        rows.extend(territory_cap_rows(cwd, registry_path));
        rows.push(blueprint_row(cwd, &answer));
        rows.push(open_pr_row(cwd));
    }
    annotate(&mut rows);
    answer["binding"] = binding_of(&rows);
    answer["rows"] = Value::Array(rows);
    answer
}

fn plain_sentence(answer: &Value) -> String {
    let rows = answer.get("rows").and_then(Value::as_array);
    if text(answer, "verdict") == "refused" {
        let reason = text(answer, "reason");
        let gate = if MACHINE_REASONS.contains(&reason) {
            "the machine gate refuses: "
        } else {
            ""
        };
        let limiting = rows.into_iter().flatten().find(|r| {
            matches!(text(r, "verdict"), "refuse" | "hold") && !text(r, "key").is_empty()
        });
        let by = limiting
            .map(|r| format!(", limited by {} = {}", text(r, "key"), text(r, "threshold")))
            .unwrap_or_default();
        return format!(
            "No more workers can start now: {gate}{}{by}.",
            text(answer, "message")
        );
    }
    let headroom = answer.get("headroom").and_then(Value::as_u64);
    let Some(b) = answer.get("binding").filter(|b| !b.is_null()) else {
        return match headroom {
            Some(n) => format!("{n} more workers can start now; no count limit binds."),
            None => "The gate did not answer, so how many workers can start is unknown.".into(),
        };
    };
    let n = headroom.unwrap_or_else(|| b.get("headroom").and_then(Value::as_u64).unwrap_or(0));
    let noun = if n == 1 { "worker" } else { "workers" };
    let limit = format!(
        "{} = {} limits that ({} running)",
        text(b, "key"),
        text(b, "threshold"),
        text(b, "measured"),
    );
    match answer.get("headroom_note").and_then(Value::as_str) {
        Some(hold) => format!("{n} more {noun} can start now: {hold}."),
        None => format!("{n} more {noun} can start now; {limit}."),
    }
}

/// Scoped limits with less room than the fleet-wide count: each limits only
/// its own workers, so it is a second line and never the answer.
fn fewer_line(answer: &Value) -> Option<String> {
    let n = answer.get("headroom").and_then(Value::as_u64)?;
    let rows = answer.get("rows").and_then(Value::as_array)?;
    let parts: Vec<String> = rows
        .iter()
        .filter(|r| !text(r, "scope").is_empty())
        .filter_map(|r| Some((r.get("left")?.as_u64()?, r)))
        .filter(|(left, _)| *left < n)
        .map(|(left, r)| format!("{} {left} ({})", text(r, "scope"), text(r, "key")))
        .collect();
    (!parts.is_empty()).then(|| format!("Fewer for some: {}.", parts.join(", ")))
}

fn row_line(row: &Value) -> String {
    let left = match row.get("left").and_then(Value::as_u64) {
        Some(n) => n.to_string(),
        None => text(row, "verdict").to_string(),
    };
    let used = row
        .get("used")
        .and_then(Value::as_u64)
        .map_or_else(|| text(row, "measured").to_string(), |n| n.to_string());
    let scope = match text(row, "scope") {
        "" => String::new(),
        scope => format!("  for {scope}"),
    };
    format!(
        "  {} = {}  used {used}  left {left}{scope}",
        text(row, "key"),
        text(row, "threshold")
    )
}

/// The human read: the plain sentence, one row per limit, then the freeze note.
pub(crate) fn human(answer: &Value) -> String {
    let mut lines = vec![plain_sentence(answer)];
    lines.extend(fewer_line(answer));
    lines.extend(
        answer
            .get("rows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| !text(r, "key").is_empty())
            .map(row_line),
    );
    lines.push(FREEZE_NOTE.to_string());
    lines.join("\n")
}

#[cfg(test)]
#[path = "spawn_gate_caps_tests.rs"]
mod tests;
