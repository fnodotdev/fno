//! A question the user posts on the board, routed to the agent best placed
//! to answer it, with the cited answer written back to the same row.
//!
//! One door, `fno inbox outstanding route`: `route "<question>" --node <id>`
//! files the question, picks the answerer (the node's live claim holder, else
//! the node's scope lead, else nobody) and wakes it; `route --answer <qid>
//! "<text>" --cite <ref>...` writes the answer back. Three events share one
//! `question_id`, so the row is their fold: posted, routed, answered. An
//! unanswerable question is answered at once, saying so.

use serde_json::{json, Value};
use std::path::Path;

const POSTED: &str = "user_question";
const ROUTED: &str = "user_question_routed";
const ANSWERED: &str = "user_question_answered";
const SENDER: &str = "fno/questions";

/// Why a route or answer wrote nothing: the store refused the write, or the
/// input broke a rule the door states.
#[derive(Debug)]
pub(crate) enum RouteError {
    Write(String),
    Refused(String),
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteError::Write(m) | RouteError::Refused(m) => f.write_str(m),
        }
    }
}

/// Who the router chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    NodeHolder(String),
    ScopeLead(String),
    Unanswerable,
}

impl Pick {
    fn kind(&self) -> &'static str {
        match self {
            Pick::NodeHolder(_) => "node_holder",
            Pick::ScopeLead(_) => "scope_lead",
            Pick::Unanswerable => "unanswerable",
        }
    }

    fn session(&self) -> Option<&str> {
        match self {
            Pick::NodeHolder(s) | Pick::ScopeLead(s) => Some(s.as_str()),
            Pick::Unanswerable => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub pick: Pick,
    pub reason: String,
}

/// The plain data the rule reads: the session holding a live claim on the
/// named node, and the session leading the node's scope.
#[derive(Debug, Clone, Default)]
pub(crate) struct Candidates {
    pub holder: Option<String>,
    pub lead: Option<String>,
}

/// The rule: the live holder of the named node, else the scope lead, else
/// nobody.
pub(crate) fn route(node: Option<&str>, c: &Candidates) -> Choice {
    let Some(node) = node else {
        return Choice {
            pick: Pick::Unanswerable,
            reason: "no node named, so there is no holder or scope lead to ask".into(),
        };
    };
    if let Some(s) = &c.holder {
        return Choice {
            pick: Pick::NodeHolder(s.clone()),
            reason: format!("{node} has a live claim held by {s}"),
        };
    }
    if let Some(s) = &c.lead {
        return Choice {
            pick: Pick::ScopeLead(s.clone()),
            reason: format!("{node} has no live holder; {s} leads its scope"),
        };
    }
    Choice {
        pick: Pick::Unanswerable,
        reason: format!("{node} has no live holder and no scope lead"),
    }
}

fn event(kind: &str, data: Value, ts: &str) -> Value {
    json!({"ts": ts, "type": kind, "source": "target", "data": data})
}

#[allow(clippy::too_many_arguments)]
/// File, route and (when someone is chosen) wake. A routed question with no
/// taker is answered on the spot, saying so.
pub(crate) fn post(
    sink: &mut dyn FnMut(&Value) -> Result<(), RouteError>,
    wake: &mut dyn FnMut(&str, &str),
    qid: &str,
    question: &str,
    node: Option<&str>,
    asker: &str,
    c: &Candidates,
    ts: &str,
) -> Result<Choice, RouteError> {
    let choice = route(node, c);
    sink(&event(
        POSTED,
        json!({"question_id": qid, "question": question, "node": node, "asker": asker}),
        ts,
    ))?;
    sink(&event(
        ROUTED,
        json!({
            "question_id": qid,
            "kind": choice.pick.kind(),
            "answerer": choice.pick.session(),
            "reason": choice.reason,
        }),
        ts,
    ))?;
    match choice.pick.session() {
        Some(session) => wake(
            session,
            &format!(
                "{SENDER}: the user asked {qid} ({}): {question}\n\nAnswer with \
                 `fno inbox outstanding route --answer {qid} \"<answer>\" --cite <file:line|node-id>...`. \
                 If you cannot answer it, say so with `--cannot` in place of `--cite`.",
                choice.reason
            ),
        ),
        None => sink(&event(
            ANSWERED,
            json!({
                "question_id": qid,
                "answer": format!("unanswerable: {}", choice.reason),
                "citations": [],
                "unanswerable": true,
                "answered_by": "router",
            }),
            ts,
        ))?,
    }
    Ok(choice)
}

/// A citation is a `path:line` or a node id (`prefix-hex`).
fn is_cite(s: &str) -> bool {
    if let Some((path, line)) = s.rsplit_once(':') {
        return !path.is_empty() && !line.is_empty() && line.chars().all(|c| c.is_ascii_digit());
    }
    match s.split_once('-') {
        Some((prefix, hex)) => {
            !prefix.is_empty()
                && prefix.chars().all(|c| c.is_ascii_lowercase())
                && hex.len() >= 3
                && hex.chars().all(|c| c.is_ascii_hexdigit())
        }
        None => false,
    }
}

/// The envelope fields the fold reads, typed once at the boundary.
#[derive(Debug, Default, serde::Deserialize)]
struct Data {
    question_id: Option<String>,
    question: Option<String>,
    kind: Option<String>,
    reason: Option<String>,
    answer: Option<String>,
    #[serde(default)]
    citations: Vec<String>,
}

#[derive(serde::Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    ty: Option<String>,
    #[serde(default)]
    data: Data,
}

/// The row one question reads as: its three events folded by id. The
/// routing and citation fields are read by the test fold, not yet by a view.
#[derive(Debug, Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Row {
    pub question: Option<String>,
    pub choice_kind: Option<String>,
    pub reason: Option<String>,
    pub answer: Option<String>,
    pub citations: Vec<String>,
}

pub(crate) fn fold(rows: &[Value], qid: &str) -> Row {
    let mut out = Row::default();
    for row in rows {
        let Ok(env) = serde_json::from_value::<Envelope>(row.clone()) else {
            continue;
        };
        if env.data.question_id.as_deref() != Some(qid) {
            continue;
        }
        let d = env.data;
        match env.ty.as_deref() {
            Some(POSTED) => out.question = d.question,
            Some(ROUTED) => {
                out.choice_kind = d.kind;
                out.reason = d.reason;
            }
            Some(ANSWERED) => {
                out.answer = d.answer;
                out.citations = d.citations;
            }
            _ => {}
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
/// Write one answer back to its row. An answer carries a citation, or says it
/// cannot answer; either way the question must exist and be unanswered.
pub(crate) fn answer(
    sink: &mut dyn FnMut(&Value) -> Result<(), RouteError>,
    rows: &[Value],
    qid: &str,
    text: &str,
    cites: &[String],
    cannot: bool,
    by: Option<&str>,
    ts: &str,
) -> Result<(), RouteError> {
    let row = fold(rows, qid);
    if row.question.is_none() {
        return Err(RouteError::Refused(format!(
            "{qid} is not a posted user question"
        )));
    }
    if row.answer.is_some() {
        return Err(RouteError::Refused(format!("{qid} is already answered")));
    }
    if let Some(bad) = cites.iter().find(|c| !is_cite(c)) {
        return Err(RouteError::Refused(format!(
            "citation {bad:?} is neither path:line nor a node id"
        )));
    }
    if cites.is_empty() && !cannot {
        return Err(RouteError::Refused(
            "an answer cites file:line or a node id; or pass --cannot".into(),
        ));
    }
    if cannot && !cites.is_empty() {
        return Err(RouteError::Refused(
            "--cannot and --cite exclude each other".into(),
        ));
    }
    let answer = if cannot {
        format!("unanswerable: {text}")
    } else {
        text.to_string()
    };
    sink(&event(
        ANSWERED,
        json!({
            "question_id": qid,
            "answer": answer,
            "citations": cites,
            "unanswerable": cannot,
            "answered_by": by,
        }),
        ts,
    ))
}

const USAGE: &str = "usage: fno inbox outstanding route \"<question>\" [--node <id>]\n       fno inbox outstanding route --answer <qid> \"<text>\" (--cite <path:line|node-id>)... | --cannot";

fn live_candidates(cwd: &Path, node: &str) -> Candidates {
    let (state, record) = crate::claims::status(&format!("node:{node}"), None);
    let holder = match state {
        crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect => {
            record.and_then(|r| r.holder.rsplit(':').next().map(String::from))
        }
        _ => None,
    };
    let lead = crate::owner_ladder::world(&crate::paths::AgentsHome::from_env(), cwd)
        .ok()
        .and_then(|w| {
            let owner = crate::owner_ladder::resolve(
                &crate::owner_ladder::Ask {
                    node: Some(node),
                    from_session: None,
                    start: crate::owner_ladder::Rung::NodeLead,
                },
                &w,
            );
            (owner.rung == crate::owner_ladder::Rung::NodeLead)
                .then_some(owner.session)
                .flatten()
        });
    Candidates { holder, lead }
}

fn mint_qid() -> String {
    let nanos = chrono::Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or_default()
        .unsigned_abs();
    format!("uq-{:x}", nanos ^ u64::from(std::process::id()))
}

fn index_rows(index: &Path) -> Vec<Value> {
    crate::event_store::journal_text(index, &[POSTED, ROUTED, ANSWERED])
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

/// The door's arguments, parsed once.
#[derive(Default)]
struct Args {
    answer_qid: Option<String>,
    node: Option<String>,
    cites: Vec<String>,
    cannot: bool,
    text: Option<String>,
}

/// `Err` carries the exit code after the refusal line printed.
fn parse(args: &[String]) -> Result<Args, i32> {
    let mut out = Args::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Err(0);
            }
            "--cannot" => out.cannot = true,
            "--answer" | "--node" | "--cite" => {
                let Some(v) = it.next() else {
                    eprintln!("route: {a} needs a value\n{USAGE}");
                    return Err(2);
                };
                match a.as_str() {
                    "--answer" => out.answer_qid = Some(v.clone()),
                    "--node" => out.node = Some(v.clone()),
                    _ => out.cites.push(v.clone()),
                }
            }
            other if other.starts_with('-') => {
                eprintln!("route: unknown argument {other:?}\n{USAGE}");
                return Err(2);
            }
            other => {
                if out.text.is_some() {
                    eprintln!("route: provide the text once\n{USAGE}");
                    return Err(2);
                }
                out.text = Some(other.to_string());
            }
        }
    }
    Ok(out)
}

/// `fno inbox outstanding route`.
pub fn run(args: &[String]) -> i32 {
    let parsed = match parse(args) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let Some(text) = parsed.text.clone() else {
        eprintln!("route: provide the question or answer text\n{USAGE}");
        return 2;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let home = crate::paths::AgentsHome::from_env();
    let journal = crate::paths::events_path(&cwd);
    let index = crate::provider_cap::questions_path(&home);
    let mut sink = |row: &Value| -> Result<(), RouteError> {
        crate::event_store::append_envelope(&journal, &row.to_string(), None)
            .map(|_| ())
            .map_err(|e| RouteError::Write(e.to_string()))?;
        crate::provider_cap::append_questions_row(&index, row).map_err(RouteError::Write)
    };
    let ts = chrono::Utc::now().to_rfc3339();
    if let Some(qid) = parsed.answer_qid.as_deref() {
        let by = crate::outstanding::session_id(&cwd);
        let done = answer(
            &mut sink,
            &index_rows(&index),
            qid,
            &text,
            &parsed.cites,
            parsed.cannot,
            by.as_deref(),
            &ts,
        );
        return match done {
            Ok(()) => {
                println!("answered {id}", id = qid);
                0
            }
            Err(e) => {
                eprintln!("route: {e}. Nothing was written.");
                2
            }
        };
    }
    if parsed.cannot || !parsed.cites.is_empty() {
        eprintln!("route: --cite and --cannot belong to --answer\n{USAGE}");
        return 2;
    }
    let candidates = parsed
        .node
        .as_deref()
        .map(|n| live_candidates(&cwd, n))
        .unwrap_or_default();
    let qid = mint_qid();
    let asker = crate::identity::person_token();
    let mut wake = |session: &str, body: &str| {
        let runner: crate::burn_watch::Runner = &mut crate::burn_watch::run_command;
        let _ = crate::burn_watch::wake_with_text(session, false, body, SENDER, runner);
    };
    let posted = post(
        &mut sink,
        &mut wake,
        &qid,
        &text,
        parsed.node.as_deref(),
        &asker,
        &candidates,
        &ts,
    );
    match posted {
        Ok(choice) => {
            println!(
                "{id} -> {}: {}",
                choice.pick.kind(),
                choice.reason,
                id = qid
            );
            0
        }
        Err(e) => {
            eprintln!("route: {e}. The question may be half-filed; rerun to file it again.");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(rows: &mut Vec<Value>, woken: &mut Vec<String>, qid: &str, c: &Candidates) -> Pick {
        let mut sink = |r: &Value| -> Result<(), RouteError> {
            rows.push(r.clone());
            Ok(())
        };
        let mut wake = |s: &str, _: &str| woken.push(s.to_string());
        post(
            &mut sink,
            &mut wake,
            qid,
            "why?",
            Some("x-1"),
            "user",
            c,
            "t0",
        )
        .unwrap()
        .pick
    }

    fn reply(
        rows: &mut Vec<Value>,
        qid: &str,
        cites: &[String],
        cannot: bool,
    ) -> Result<(), RouteError> {
        let mut out: Vec<Value> = Vec::new();
        let done = answer(
            &mut |r: &Value| -> Result<(), RouteError> {
                out.push(r.clone());
                Ok(())
            },
            rows,
            qid,
            "because of the claim",
            cites,
            cannot,
            Some("s-hold"),
            "t1",
        );
        rows.extend(out);
        done
    }

    #[test]
    fn a_question_routes_to_the_holder_then_the_lead_and_the_cited_answer_lands_on_its_row() {
        let mut rows: Vec<Value> = Vec::new();
        let mut woken: Vec<String> = Vec::new();
        let both = Candidates {
            holder: Some("s-hold".into()),
            lead: Some("s-lead".into()),
        };
        let lead_only = Candidates {
            holder: None,
            lead: Some("s-lead".into()),
        };
        assert_eq!(
            file(&mut rows, &mut woken, "q1", &both),
            Pick::NodeHolder("s-hold".into())
        );
        assert_eq!(
            file(&mut rows, &mut woken, "q2", &lead_only),
            Pick::ScopeLead("s-lead".into())
        );
        assert_eq!(
            file(&mut rows, &mut woken, "q3", &Candidates::default()),
            Pick::Unanswerable
        );
        assert_eq!(woken, vec!["s-hold", "s-lead"]);
        assert!(fold(&rows, "q3")
            .answer
            .unwrap()
            .starts_with("unanswerable:"));

        assert!(reply(&mut rows, "q1", &[], false)
            .unwrap_err()
            .to_string()
            .contains("cites"));
        assert!(reply(&mut rows, "q1", &["nope".into()], false)
            .unwrap_err()
            .to_string()
            .contains("neither"));
        reply(
            &mut rows,
            "q1",
            &["crates/a.rs:12".into(), "docs/b.md:3".into()],
            false,
        )
        .unwrap();
        let q1 = fold(&rows, "q1");
        assert_eq!(q1.question.as_deref(), Some("why?"));
        assert_eq!(q1.choice_kind.as_deref(), Some("node_holder"));
        assert_eq!(q1.answer.as_deref(), Some("because of the claim"));
        assert_eq!(q1.citations, vec!["crates/a.rs:12", "docs/b.md:3"]);
        assert!(reply(&mut rows, "q1", &[], true)
            .unwrap_err()
            .to_string()
            .contains("already answered"));
    }
}
