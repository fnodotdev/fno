//! `fno backlog move release-hold <node> --evidence <decision-id>`: the
//! backlog door that lifts a met `dispatch_hold`. It rides the same writer
//! and evidence guard as the `authorized-merge` `hold-release` op, then
//! posts one `ruling` row on the node's thread naming who lifted the hold,
//! the evidence, and the hold's own reason and release condition.

use crate::gate::merge_hold;
use crate::graph_get::default_graph_path;
use serde_json::{json, Value};

const HELP: &str = "Usage: fno backlog move release-hold NODE --evidence DECISION_ID [--why TEXT]

Lift a node's dispatch_hold once its release_when is met. DECISION_ID names
the live ruling that proves it. A hold the user set, or one that names a
question, lifts only on an operator or chat_attested ruling at the node or
the question. The thread gets one ruling row: who lifted it, the evidence,
and the hold's reason and release_when.
";

/// A usage refusal: the message the command prints before exit 2.
struct Usage(String);

struct Args {
    node: String,
    evidence: String,
    why: Option<String>,
}

fn parse(tail: &[String]) -> Result<Args, Usage> {
    let (mut node, mut evidence, mut why) = (None, None, None);
    let mut it = tail.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--evidence" => evidence = it.next().cloned(),
            "--why" => why = it.next().cloned(),
            other if other.starts_with("--") => return Err(Usage(format!("unknown flag {other}"))),
            other if node.is_none() => node = Some(other.to_string()),
            other => return Err(Usage(format!("unexpected argument {other}"))),
        }
    }
    let node = node.ok_or_else(|| Usage("a NODE id is required".into()))?;
    let evidence = evidence
        .filter(|e| !e.trim().is_empty())
        .ok_or_else(|| Usage("--evidence DECISION_ID is required".into()))?;
    Ok(Args {
        node,
        evidence,
        why,
    })
}

pub fn run(tail: &[String]) -> i32 {
    if tail.is_empty() || tail.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return if tail.is_empty() { 2 } else { 0 };
    }
    let args = match parse(tail) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Error: {}", e.0);
            return 2;
        }
    };
    let held = read_receipt(&merge_hold::run(
        "hold-verdict",
        &json!({"node": args.node}),
    ));
    let released = read_receipt(&merge_hold::run(
        "hold-release",
        &json!({"node": args.node, "evidence": args.evidence}),
    ));
    let outcome = released
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("");
    if outcome != "released" {
        let detail = released.get("detail").and_then(Value::as_str).unwrap_or("");
        eprintln!("refused: {} {detail}", outcome.trim());
        return released
            .get("exit_code")
            .and_then(Value::as_i64)
            .map_or(1, |c| c.clamp(1, 125) as i32);
    }
    let field = |k: &str| {
        held.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let body = ruling_text(
        &args.evidence,
        args.why.as_deref(),
        &field("set_by"),
        &field("reason"),
        &field("release_when"),
    );
    let node_id = released
        .get("node")
        .and_then(Value::as_str)
        .unwrap_or(&args.node)
        .to_string();
    println!(
        "released the dispatch_hold on {node_id} (evidence {})",
        args.evidence
    );
    if let Err(e) = super::note_cli::post_ruling(&default_graph_path(), &node_id, body) {
        eprintln!(
            "warning: the hold lifted but the thread record failed: {}",
            e.0
        );
        return 1;
    }
    0
}

fn read_receipt(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({"outcome": "error", "detail": raw}))
}

fn ruling_text(
    evidence: &str,
    why: Option<&str>,
    set_by: &str,
    reason: &str,
    release_when: &str,
) -> String {
    let mut text = format!(
        "Released the dispatch_hold on evidence {evidence}. Hold: set_by={set_by}; \
         reason={reason}; release_when={release_when}."
    );
    if let Some(w) = why.filter(|w| !w.trim().is_empty()) {
        text.push_str(&format!(" Why: {}", w.trim()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_needs_node_and_evidence() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse(&v(&["x-1"])).is_err());
        assert!(parse(&v(&["--evidence", "D1"])).is_err());
        let ok = parse(&v(&["x-1", "--evidence", "D3591", "--why", "met"])).unwrap();
        assert_eq!((ok.node.as_str(), ok.evidence.as_str()), ("x-1", "D3591"));
        assert_eq!(ok.why.as_deref(), Some("met"));
    }

    #[test]
    fn ruling_names_evidence_and_the_old_hold() {
        let t = ruling_text(
            "D3591",
            Some("answered"),
            "lead:lara",
            "r",
            "user answers D1",
        );
        assert!(t.contains("D3591") && t.contains("lead:lara"));
        assert!(t.contains("user answers D1") && t.contains("Why: answered"));
    }
}
