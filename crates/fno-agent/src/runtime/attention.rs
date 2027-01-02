//! The attention-item model: a read-time projection over the three stores
//! that already exist (question journals, escalation notes, the user lane).
//! No new store; the mux overlay, the sinks and the future answer endpoint
//! all read this one projection. Every user-facing name here is `question`,
//! `pin` or `mine`; "attention item" stays inside code and the plan.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// One `operator_question_closed` fold row: the last close per question id.
#[derive(Debug, Clone, PartialEq)]
pub struct Closed {
    pub answer: String,
    pub ts: String,
    pub closed_by: String,
    pub reason: String,
}

/// The last `operator_question_closed` row per question id, folded from the
/// raw journal text the projection read. Pure, so the arm and a test share
/// it.
pub fn closes(journals_raw: &str) -> HashMap<String, Closed> {
    let mut out: HashMap<String, Closed> = HashMap::new();
    for line in journals_raw.lines() {
        if line.trim().is_empty() || !line.contains("operator_question_closed") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue; // torn/malformed tail line: skip, never abort
        };
        if v.get("type").and_then(Value::as_str) != Some("operator_question_closed") {
            continue;
        }
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let field = |name: &str| -> String {
            data.get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let Some(qid) = data.get("question_id").and_then(Value::as_str) else {
            continue;
        };
        out.insert(
            qid.to_string(),
            Closed {
                answer: field("answer"),
                ts: v
                    .get("ts")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                closed_by: field("closed_by"),
                reason: field("reason"),
            },
        );
    }
    out
}

/// Question ids the user answered themselves: an unsuperseded
/// `attention_answer` row whose record is not a delegate. A sink close for
/// one of these sends nothing - the user watched it close on their own tap.
/// Pure, so the arm and a test share it.
pub fn user_answered(journals_raw: &str) -> std::collections::HashSet<String> {
    let mut out: std::collections::HashSet<String> = std::collections::HashSet::new();
    for line in journals_raw.lines() {
        if line.trim().is_empty() || !line.contains("attention_answer") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue; // torn/malformed tail line: skip, never abort
        };
        if v.get("type").and_then(Value::as_str) != Some("attention_answer") {
            continue;
        }
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        if data.get("superseded").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if data.get("delegate").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(qid) = data.get("item_id").and_then(Value::as_str) {
            out.insert(qid.to_string());
        }
    }
    out
}

/// Every question id an `operator_question` row names across the question
/// stores. A page whose id is absent here and has no close row is a question
/// the stores no longer hold: no beat can ever name its close. A store that
/// holds no ask row at all may be a lost store, so the set is empty then and
/// no page closes as lost until every store reads asks again.
pub fn asked_ids(stores: &[String]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for store in stores {
        if !collect_asks(store, &mut out) {
            return std::collections::HashSet::new();
        }
    }
    out
}

/// Adds the store's ask ids to `out`; false when it holds no ask row.
fn collect_asks(journal: &str, out: &mut std::collections::HashSet<String>) -> bool {
    let mut any = false;
    for line in journal.lines() {
        if !line.contains("operator_question") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) != Some("operator_question") {
            continue;
        }
        if let Some(qid) = str_field(&v, "question_id") {
            out.insert(qid.to_string());
            any = true;
        }
    }
    any
}

/// Who asked, and how to reach them. `live` is `None` when unmeasured, never
/// `false` by inference. `reach` is the exact command that opens the asking
/// session (from the agents registry), `None` when no live row joins.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Asker {
    pub handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reach: Option<String>,
    /// The person behind the asking machine: a display name, never proof.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemOption {
    pub n: u32,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub pros: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub cons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recommendation {
    pub option: u32,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downside: Option<String>,
}

/// One item. Field names are the OpenAPI contract (`docs/architecture/
/// attention-items.md`); they are the wire shape the sinks and the endpoint
/// share, so they do not follow this repo's rust naming beyond serde defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct AttentionItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_batch: Option<String>,
    pub id: String,
    /// `question` (someone waits) | `pin` (an action left for the user) | `mine`.
    pub kind: String,
    /// One line, no ids needed to read it.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Routing key, from the asker's cwd.
    pub project: String,
    /// `high` when the item blocks nodes or carries a class, else `normal`.
    pub priority: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_silence: Option<String>,
    /// The user's snooze, folded from the last `operator_question_snoozed`
    /// row: an RFC 3339 time or the word `reply`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub blocks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asker: Option<Asker>,
    /// The asking session's node, or the literal `none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_because: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options_rationale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<Recommendation>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub options: Vec<ItemOption>,
    /// What the asker has not thought through yet; `none found` is not
    /// accepted, the asker names what it did not check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknowns: Option<String>,
    /// `yes | costly | no`; says whether a lead may answer instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reversible: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_if_wrong: Option<String>,
    /// What the asker does while it waits: stops, or proceeds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meanwhile: Option<String>,
    /// False when any required field for the kind is absent; a sink never
    /// delivers a not-ready item.
    pub ready: bool,
    /// Names of the absent required fields.
    pub missing: Vec<String>,
    /// `open | answered | withdrawn`.
    pub state: String,
    /// True when the fact the question waits on has resolved while the row
    /// is still open: its node, or any blocks id, reads `done` or
    /// `superseded`. Computed by the `needs --items` read against the graph;
    /// an unreadable graph marks nothing, so a sink never invents it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub settled: bool,
    /// The machine that asked, on a copy pulled from another machine of the
    /// store; `None` for a question asked here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The short number (`Q87`), joined at read time from `fno_numbers`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The probe arm's last reading for a question, joined at read time
    /// from the daemon's cache; the hook line renders its last check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<serde_json::Value>,
    /// Absolute paths of the screenshots the ask copied into the vault.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub images: Vec<String>,
    /// Who asked: handle, session id, registry name, harness and host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Value>,
    /// The ladder rung the row sits at, and every rung it climbed from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rung: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub via: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tried: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// Who the question serves; absent rows render the audience? chip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audience: Option<String>,
    /// The persona jobs the question names (`--job <persona>/<job-slug>`).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub job: Vec<String>,
    /// The node's title and graph status, joined at read time by `needs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_stage: Option<String>,
}

/// Every defect, so the asker fixes the row instead of a sink dropping it
/// silently (mirrors `escalation::problems`).
pub fn problems(item: &AttentionItem) -> Vec<String> {
    let mut out = Vec::new();
    if matches!(item.kind.as_str(), "question" | "pin") {
        match &item.asker {
            None => out.push("missing asker".to_string()),
            Some(a) if a.handle.trim().is_empty() => out.push("missing asker".to_string()),
            Some(_) => {}
        }
        // Only a lead sees a worker's blocker, and its raiser can hold no node.
        let leads_only = crate::question_ladder::is_machine_blocker(
            item.subject.as_deref(),
            item.class.as_deref().unwrap_or(""),
            !item.options.is_empty(),
        );
        // A permission ask holds a live call whether or not the worker is on
        // a task; the intake lets only the hold door file one without a node.
        let held_call = item
            .subject
            .as_deref()
            .is_some_and(|s| s.contains(crate::thread_permission::SUBJECT_MARK));
        if !leads_only && !held_call && item.node.as_ref().is_none_or(|n| n.trim().is_empty()) {
            out.push("missing node".to_string());
        }
        if item
            .blocked_because
            .as_ref()
            .is_none_or(|b| b.trim().is_empty())
        {
            out.push("missing blocked_because".to_string());
        }
        if item.unknowns.as_ref().is_none_or(|u| u.trim().is_empty()) {
            out.push("missing unknowns".to_string());
        }
    }
    if item.kind == "question" {
        if item.options.len() < 2 {
            out.push("fewer than two options".to_string());
        }
        for (i, option) in item.options.iter().enumerate() {
            if option.text.trim().is_empty() {
                out.push(format!("option {} has no text", i + 1));
            }
            if option.next.as_ref().is_none_or(|n| n.trim().is_empty()) {
                out.push(format!("option {} has no next", i + 1));
            }
        }
        if item
            .options_rationale
            .as_ref()
            .is_none_or(|r| r.trim().is_empty())
        {
            out.push("missing options_rationale".to_string());
        }
        match &item.recommendation {
            None => out.push("missing recommendation".to_string()),
            Some(r) => {
                if r.option == 0 || r.option as usize > item.options.len() {
                    out.push("recommendation outside the options".to_string());
                }
                if r.why.trim().is_empty() {
                    out.push("recommendation has no why".to_string());
                }
            }
        }
        match item.reversible.as_deref() {
            None | Some("") => out.push("missing reversible".to_string()),
            Some("costly")
                if item
                    .cost_if_wrong
                    .as_ref()
                    .is_none_or(|c| c.trim().is_empty()) =>
            {
                out.push("missing cost_if_wrong".to_string());
            }
            Some(v) if !matches!(v, "yes" | "costly" | "no") => {
                out.push(format!("unknown reversible: {v}"));
            }
            Some(_) => {}
        }
        if item.meanwhile.as_ref().is_none_or(|m| m.trim().is_empty()) {
            out.push("missing meanwhile".to_string());
        }
        // A ladder row on the user's board carries what every rung checked
        // and what silence means; a row from before the ladder does not.
        if item.rung.is_some() {
            for (name, value) in [
                ("class", &item.class),
                ("tried", &item.tried),
                ("on_silence", &item.on_silence),
                ("deadline", &item.deadline),
            ] {
                if value.as_ref().is_none_or(|v| v.trim().is_empty()) {
                    out.push(format!("missing {name}"));
                }
            }
        }
    }
    out
}

impl AttentionItem {
    pub(crate) fn is_permission_ask(&self) -> bool {
        self.subject
            .as_deref()
            .is_some_and(|s| s.contains(crate::thread_permission::SUBJECT_MARK))
    }

    /// `ready` and `missing` derived from [`problems`], so the gate and the
    /// message the asker receives can never disagree.
    pub fn seal_readiness(&mut self) {
        self.missing = problems(self);
        self.ready = self.missing.is_empty();
    }
}

/// The defects the board would print for this `operator_question` envelope,
/// read through the same projection, so a write door refuses exactly what
/// the board would show as `missing:`. An envelope with no id yet (the mint
/// stamps it after the check) projects under a placeholder.
pub(crate) fn envelope_problems(event: &Value) -> Vec<String> {
    let mut event = event.clone();
    if str_field(&event, "question_id").is_none() {
        if let Some(data) = event.get_mut("data").and_then(Value::as_object_mut) {
            data.insert("question_id".into(), Value::from("unminted"));
        }
    }
    item_from_question_row(&event, "").map_or_else(
        || vec!["not an operator_question envelope".to_string()],
        |item| item.missing,
    )
}

/// Envelope-agnostic scalar read: nested under `data` (unified rows) or
/// top-level (retired flat rows). Same shape `needs.rs` keeps locally.
fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get("data")
        .and_then(|d| d.get(key))
        .or_else(|| v.get(key))
        .and_then(|f| f.as_str())
}

fn arr_field<'a>(v: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    v.get("data")
        .and_then(|d| d.get(key))
        .or_else(|| v.get(key))
        .and_then(|f| f.as_array())
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The asker's project: the canonical checkout's name while the cwd still
/// exists, so a worker in `<base>/<repo>/<node>` routes to `<repo>`, not to
/// its node id. A cwd that is gone keeps the basename.
fn project_of(cwd: &str) -> String {
    let path = std::path::Path::new(cwd);
    if path.is_dir() {
        if let Some(name) = crate::paths::canonical_repo_root(path)
            .as_deref()
            .and_then(std::path::Path::file_name)
            .and_then(|n| n.to_str())
        {
            return name.to_string();
        }
    }
    basename(cwd).to_string()
}

/// The row's visible title: the question's first line with a leading
/// machine-internal dedupe bracket dropped (`[watchdog-stale:key] prose` ->
/// `prose`); a marker-only first line yields the next prose line. The stored
/// body keeps the full text - the bracket is the `already_asked` dedupe key
/// (the stale-escalate fold reads it), so it never leaves
/// the body, only the title.
pub(crate) fn display_title(question: &str) -> String {
    let mut lines = question.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return String::new();
    };
    let prose = strip_marker_bracket(first);
    if !prose.is_empty() {
        return prose.to_string();
    }
    lines.next().unwrap_or("").to_string()
}

/// `[<multiword-kebab-token>:<key>]` followed by a space or end-of-line: the
/// durable askers' dedupe bracket (`watchdog-stale`, `reap-hold`, ... - every
/// shipped token is hyphenated). A bracket a question opens with on purpose -
/// a single-word or uppercase token, a key with no colon inside - stays
/// untouched.
fn strip_marker_bracket(line: &str) -> &str {
    let Some(rest) = line.strip_prefix('[') else {
        return line;
    };
    let Some(close) = rest.find(']') else {
        return line;
    };
    let Some((token, key)) = rest[..close].split_once(':') else {
        return line;
    };
    let kebab = token.contains('-')
        && token
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !kebab || key.is_empty() {
        return line;
    }
    let after = &rest[close + 1..];
    match after.chars().next() {
        // End of line: the marker-only line display_title falls through from.
        None => after,
        // The emitters write `] ` before the prose; a bracket followed by
        // any other character is content the title keeps.
        Some(ch) if ch.is_whitespace() => after.trim_start(),
        Some(_) => line,
    }
}

pub(crate) fn question_item(row: &Value, ts: &str) -> Option<AttentionItem> {
    item_from_question_row(row, ts)
}

/// Build one item from an `operator_question` row (`data` fields read
/// envelope-agnostically). `data.context`, when present, carries the
/// structured context fields the Rust intake writes (wave 3); bare
/// `options` strings arrive without `next`/`pros`/`cons` and read not-ready.
fn item_from_question_row(row: &Value, ts: &str) -> Option<AttentionItem> {
    let qid = str_field(row, "question_id")?;
    let question = str_field(row, "question").unwrap_or("");
    let title = display_title(question);
    let ask = str_field(row, "ask").unwrap_or("");
    let options: Vec<ItemOption> = arr_field(row, "options")
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, o)| match o {
                    Value::String(text) => ItemOption {
                        n: i as u32 + 1,
                        text: text.clone(),
                        next: None,
                        pros: vec![],
                        cons: vec![],
                    },
                    Value::Object(_) => ItemOption {
                        n: o.get("n").and_then(Value::as_u64).unwrap_or(i as u64 + 1) as u32,
                        text: o
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        next: o.get("next").and_then(Value::as_str).map(str::to_string),
                        pros: o
                            .get("pros")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        cons: o
                            .get("cons")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                    _ => ItemOption {
                        n: i as u32 + 1,
                        text: String::new(),
                        next: None,
                        pros: vec![],
                        cons: vec![],
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    let kind = if options.is_empty() && !ask.is_empty() {
        "pin"
    } else {
        "question"
    };
    let ctx = row
        .get("data")
        .and_then(|d| d.get("context"))
        .or_else(|| row.get("context"));
    let ctx_str = |key: &str| -> Option<String> {
        ctx.and_then(|c| c.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let blocks: Vec<String> = arr_field(row, "blocks")
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let asker = str_field(row, "asker").map(|handle| Asker {
        handle: handle.to_string(),
        session_id: str_field(row, "session_id").map(str::to_string),
        harness: ctx_str("harness"),
        rank: ctx_str("rank"),
        live: None,
        reach: ctx
            .and_then(|c| c.get("reach"))
            .and_then(Value::as_str)
            .map(str::to_string),
        person: str_field(row, "person").map(str::to_string),
    });
    let recommendation = ctx.and_then(|c| c.get("recommendation")).and_then(|r| {
        Some(Recommendation {
            option: r.get("option").and_then(Value::as_u64)? as u32,
            why: r
                .get("why")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            downside: r
                .get("downside")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    });
    // A question asked on another machine names that machine's vault; a
    // path missing here re-roots onto this machine's synced copy.
    let images: Vec<String> = arr_field(row, "images")
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|p| {
                    if Path::new(p).exists() {
                        return p.to_string();
                    }
                    let cwd = std::env::current_dir().unwrap_or_default();
                    crate::escalation::rebase_vault_path(p, &cwd)
                        .filter(|local| local.exists())
                        .map_or_else(|| p.to_string(), |l| l.to_string_lossy().into_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    let mut item = AttentionItem {
        images,
        number: None,
        host: crate::question_bus::peer_origin(row).map(|_| {
            str_field(row, "host")
                .unwrap_or("another machine")
                .to_string()
        }),
        recovery_batch: row
            .get("_recovery_batch")
            .and_then(Value::as_str)
            .map(str::to_owned),
        id: qid.to_string(),
        kind: kind.to_string(),
        title,
        body: Some(question.to_string()).filter(|b| !b.is_empty()),
        project: str_field(row, "cwd").map(project_of).unwrap_or_default(),
        priority: String::new(),
        created_at: ts.to_string(),
        deadline: ctx_str("deadline"),
        on_silence: ctx_str("on_silence"),
        snoozed_until: None,
        class: ctx_str("class").or_else(|| str_field(row, "class").map(str::to_string)),
        origin: row.get("data").and_then(|d| d.get("origin")).cloned(),
        rung: row.get("data").and_then(|d| d.get("rung")).cloned(),
        via: arr_field(row, "via").cloned().unwrap_or_default(),
        tried: ctx_str("tried"),
        evidence: ctx_str("evidence"),
        audience: row
            .get("data")
            .and_then(crate::backlog::audience::stored_audience)
            .and_then(Value::as_str)
            .map(str::to_string),
        job: row
            .get("data")
            .and_then(Value::as_object)
            .map(|d| crate::backlog::outstanding::str_list(d, "job"))
            .unwrap_or_default(),
        node_title: None,
        node_stage: None,
        blocks,
        subject: str_field(row, "subject").map(str::to_string),
        asker,
        node: str_field(row, "node").map(str::to_string),
        blocked_because: ctx_str("blocked_because"),
        options_rationale: ctx_str("options_rationale"),
        recommendation,
        options,
        unknowns: ctx_str("unknowns"),
        reversible: ctx_str("reversible"),
        cost_if_wrong: ctx_str("cost_if_wrong"),
        meanwhile: ctx_str("meanwhile"),
        ready: false,
        missing: vec![],
        state: "open".to_string(),
        settled: false,
        probe: None,
    };
    item.priority = if item.blocks.is_empty() && item.class.is_none() {
        "normal"
    } else {
        "high"
    }
    .to_string();
    // A question with no text names its asker and node instead of showing a
    // bare id down every consumer: the row always carries who asked.
    if item.title.is_empty() {
        if let Some(handle) = item.asker.as_ref().map(|a| a.handle.as_str()) {
            item.title = match item.node.as_deref() {
                Some(node) if !node.is_empty() => format!("from {handle} on {node}"),
                _ => format!("from {handle}"),
            };
        }
    }
    item.seal_readiness();
    Some(item)
}

/// One escalation note becomes a `question` item with `class` and `deadline`.
fn item_from_note(slug: &str, text: &str) -> Option<AttentionItem> {
    let esc = crate::escalation::parse(text);
    if !crate::escalation::is_open(&esc) {
        return None;
    }
    let options: Vec<ItemOption> = esc
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| ItemOption {
            n: i as u32 + 1,
            text: o.text.clone(),
            next: (!o.next.is_empty()).then(|| o.next.clone()),
            pros: vec![],
            cons: vec![],
        })
        .collect();
    // Notes written before the Blocked because section existed keep their
    // why-now reading; the newer section wins when present.
    let blocked = if esc.blocked_because.is_empty() {
        esc.why_now.clone()
    } else {
        esc.blocked_because.clone()
    };
    let mut item = AttentionItem {
        host: None,
        number: None,
        recovery_batch: None,
        id: format!("note-{slug}"),
        kind: "question".to_string(),
        title: esc.title.clone(),
        body: (!esc.deciding.is_empty()).then(|| esc.deciding.clone()),
        project: String::new(),
        priority: "high".to_string(),
        created_at: esc.raised_at.clone(),
        deadline: (!esc.deadline.is_empty()).then(|| esc.deadline.clone()),
        on_silence: (!esc.on_silence.is_empty()).then(|| esc.on_silence.clone()),
        snoozed_until: None,
        class: (!esc.class.is_empty()).then(|| esc.class.clone()),
        blocks: esc.node.clone().into_iter().collect(),
        subject: esc.subject.clone(),
        asker: (!esc.raised_by.is_empty()).then(|| Asker {
            handle: esc.raised_by.clone(),
            session_id: None,
            harness: None,
            rank: None,
            live: None,
            reach: None,
            person: None,
        }),
        node: esc.node.clone(),
        blocked_because: (!blocked.is_empty()).then_some(blocked),
        options_rationale: (!esc.options_rationale.is_empty())
            .then(|| esc.options_rationale.clone()),
        recommendation: esc.recommend.map(|n| Recommendation {
            option: n as u32,
            why: esc.recommendation.clone(),
            downside: (!esc.downside.is_empty()).then(|| esc.downside.clone()),
        }),
        options,
        unknowns: (!esc.unknowns.is_empty()).then(|| esc.unknowns.clone()),
        reversible: (!esc.reversible.is_empty()).then(|| esc.reversible.clone()),
        cost_if_wrong: (!esc.cost_if_wrong.is_empty()).then(|| esc.cost_if_wrong.clone()),
        meanwhile: (!esc.meanwhile.is_empty()).then(|| esc.meanwhile.clone()),
        ready: false,
        missing: vec![],
        state: "open".to_string(),
        settled: false,
        images: vec![],
        ..Default::default()
    };
    item.seal_readiness();
    Some(item)
}

fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Lane lines the user wrote: `- [ ] text` with no `-> node` or
/// `-> parked:` suffix (those are linked or parked, not open).
fn mine_items(lane_text: &str) -> Vec<AttentionItem> {
    let mut out = Vec::new();
    for line in lane_text.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("- [ ] ") else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() || rest.contains("-> ") {
            continue;
        }
        out.push(AttentionItem {
            host: None,
            number: None,
            recovery_batch: None,
            id: format!("mine-{:016x}", fnv1a(rest)),
            kind: "mine".to_string(),
            title: rest.to_string(),
            body: None,
            project: "user".to_string(),
            priority: "normal".to_string(),
            created_at: String::new(),
            deadline: None,
            on_silence: None,
            snoozed_until: None,
            class: None,
            blocks: vec![],
            subject: None,
            asker: None,
            node: None,
            blocked_because: None,
            options_rationale: None,
            recommendation: None,
            options: vec![],
            unknowns: None,
            reversible: None,
            cost_if_wrong: None,
            meanwhile: None,
            ready: true,
            missing: vec![],
            state: "open".to_string(),
            settled: false,
            images: vec![],
            ..Default::default()
        });
    }
    out
}

/// One `operator_question_snoozed` row, typed once at the boundary.
#[derive(serde::Deserialize)]
struct SnoozeRow {
    #[serde(default)]
    ts: String,
    data: SnoozeData,
}

#[derive(serde::Deserialize)]
struct SnoozeData {
    question_id: String,
    until: String,
}

/// The last snooze per question id, folded from raw journal text: its
/// `until` (an RFC 3339 time or `reply`). A later row replaces an earlier
/// one; a malformed row is skipped.
pub(crate) fn snoozes(raw: &str) -> HashMap<String, String> {
    let mut last: HashMap<String, (String, String)> = HashMap::new();
    for line in raw
        .lines()
        .filter(|l| l.contains("operator_question_snoozed"))
    {
        let Ok(row) = serde_json::from_str::<SnoozeRow>(line) else {
            continue;
        };
        let newer = last
            .get(&row.data.question_id)
            .is_none_or(|(prev, _)| row.ts >= *prev);
        if newer {
            last.insert(row.data.question_id, (row.ts, row.data.until));
        }
    }
    last.into_iter().map(|(q, (_, u))| (q, u)).collect()
}

/// Why a question is, or is not, worth the user's attention right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quiet {
    /// A snooze holds it: an RFC 3339 time, or `reply` (until answered).
    Snoozed(String),
    /// Before its deadline: a quiet line on the user's list.
    BeforeDeadline(String),
    /// At or past the effective deadline. `epoch` counts whole 24h windows
    /// past it, so a `wait` question surfaces once per window.
    Due { epoch: u64 },
}

/// A question with no deadline gets one a day after it was asked.
const DEFAULT_DEADLINE_SECS: i64 = 24 * 60 * 60;

fn parse_epoch(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|t| t.timestamp())
}

/// The quiet state from the fields every consumer holds. A malformed
/// `snoozed_until` or `deadline` reads as absent, so bad text never hides a
/// question. A snooze moves the silence default to the later of the
/// deadline and its own end, so a take-recommended question never fires its
/// default inside the user's snooze.
pub fn quiet_from(
    created_at: &str,
    deadline: Option<&str>,
    snoozed_until: Option<&str>,
    now: i64,
) -> Quiet {
    let snooze = snoozed_until.map(str::trim).filter(|s| !s.is_empty());
    if snooze == Some("reply") {
        return Quiet::Snoozed("reply".to_string());
    }
    let snooze_end = snooze.and_then(parse_epoch);
    if let (Some(until), Some(end)) = (snooze, snooze_end) {
        if now < end {
            return Quiet::Snoozed(until.to_string());
        }
    }
    let explicit = deadline.and_then(|d| parse_epoch(d).map(|t| (d, t)));
    let effective = match (explicit, parse_epoch(created_at)) {
        (Some((_, t)), _) => Some(t),
        (None, Some(t)) => Some(t + DEFAULT_DEADLINE_SECS),
        (None, None) => None,
    };
    let effective = match (effective, snooze_end) {
        (Some(d), Some(s)) => Some(d.max(s)),
        (d, _) => d,
    };
    match effective {
        Some(at) if now < at => Quiet::BeforeDeadline(
            explicit
                .map(|(d, _)| d.to_string())
                .unwrap_or_else(|| iso(at)),
        ),
        Some(at) => Quiet::Due {
            epoch: ((now - at) / DEFAULT_DEADLINE_SECS).max(0) as u64,
        },
        None => Quiet::Due { epoch: 0 },
    }
}

fn iso(epoch: i64) -> String {
    chrono::DateTime::from_timestamp(epoch, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// `quiet_from` over a projected item.
pub fn quiet_until(item: &AttentionItem, now: i64) -> Quiet {
    quiet_from(
        &item.created_at,
        item.deadline.as_deref(),
        item.snoozed_until.as_deref(),
        now,
    )
}

/// The projection: every open item across the three stores, board order
/// (high priority first, then newest, then id for determinism). `journals_raw`
/// is the newline-joined question journals, `notes` the (slug, text) pairs of
/// the escalation notes, `lane_text` the user lane file. All arguments are
/// pre-read text, so tests need no disk.
pub fn project(
    journals_raw: &str,
    notes: &[(String, String)],
    lane_text: &str,
    _now: u64,
) -> Vec<AttentionItem> {
    let mut items: Vec<AttentionItem> = Vec::new();
    // Latest ask of a qid wins; a close row drops the item; an unsuperseded
    // `attention_answer` row flips the state to `answered` (first answer wins).
    let mut asked: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let mut closed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut answered_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let snoozes = snoozes(journals_raw);
    for line in journals_raw.lines() {
        if line.trim().is_empty()
            || !(line.contains("operator_question") || line.contains("attention_answer"))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue; // torn/malformed tail line: skip, never abort
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "operator_question" => {
                if let Some(qid) = str_field(&v, "question_id") {
                    if crate::question_ladder::envelope_on_board(&v) {
                        asked.insert(qid.to_string(), v);
                    } else {
                        asked.remove(qid);
                    }
                }
            }
            "operator_question_closed" => {
                if let Some(qid) = str_field(&v, "question_id") {
                    closed.insert(qid.to_string());
                }
            }
            "attention_answer" => {
                let superseded = v
                    .get("data")
                    .and_then(|d| d.get("superseded"))
                    .and_then(Value::as_bool)
                    == Some(true);
                if !superseded {
                    if let Some(qid) = str_field(&v, "item_id") {
                        answered_ids.insert(qid.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    for (qid, row) in &asked {
        if closed.contains(qid) {
            continue;
        }
        let ts = row.get("ts").and_then(Value::as_str).unwrap_or("");
        if let Some(mut item) = item_from_question_row(row, ts) {
            if answered_ids.contains(qid) {
                item.state = "answered".to_string();
            }
            item.snoozed_until = snoozes.get(qid).cloned();
            items.push(item);
        }
    }
    for (slug, text) in notes {
        if let Some(mut item) = item_from_note(slug, text) {
            let restates_open_ask = items.iter().any(|q| {
                q.kind == "question"
                    && !q.id.starts_with("note-")
                    && crate::escalation::same_question(
                        item.subject.as_deref(),
                        item.node.as_deref(),
                        q.subject.as_deref(),
                        q.node.as_deref(),
                    )
            });
            if restates_open_ask {
                continue;
            }
            if answered_ids.contains(&format!("note-{slug}")) {
                item.state = "answered".to_string();
            }
            items.push(item);
        }
    }
    items.extend(mine_items(lane_text));
    items.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

/// Join each question item's asker to the agents registry: a row whose
/// liveness reads alive yields `fno agent session attach <name>`. A miss or an
/// unmeasured row leaves `reach` None (unmeasured, never false).
pub fn attach_reach(items: &mut [AttentionItem], registry: &crate::state::Registry) {
    for item in items {
        let Some(asker) = item.asker.as_mut() else {
            continue;
        };
        if asker.reach.is_some() {
            continue;
        }
        let Some(row) = registry.find(&asker.handle) else {
            continue;
        };
        if row.liveness.as_deref() == Some("alive") {
            asker.live = Some(true);
            asker.reach = Some(format!("fno agent session attach {}", row.name));
        }
    }
}

/// One recently-answered item, as the panel shows it: an answer or delivery
/// row under [`ANSWERED_TTL_S`] old. `rung`/`outcome` stay empty until the
/// arm's first delivery row lands.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answered {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asker: Option<String>,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rung: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub at: String,
    /// The epoch second this row leaves the panel.
    #[serde(skip)]
    pub until: u64,
}

/// The answered fold: closed or answered items whose answer or delivery row
/// is under [`ANSWERED_TTL_S`] old, newest first. Reads the same raw journal
/// text `project` reads, so tests need no disk.
pub fn answered(journals_raw: &str, now: u64) -> Vec<Answered> {
    let ttl = ANSWERED_TTL_S;
    // Last ask per id (title/asker/options), first unsuperseded answer per
    // id, last delivery per id.
    let mut asks: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    let mut answers: std::collections::HashMap<String, (String, Value)> =
        std::collections::HashMap::new();
    let mut deliveries: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for line in journals_raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !(line.contains("operator_question")
            || line.contains("attention_answer")
            || line.contains("attention_delivery"))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "operator_question" => {
                if let Some(qid) = str_field(&v, "question_id") {
                    if crate::question_ladder::envelope_on_board(&v) {
                        asks.insert(qid.to_string(), v.clone());
                    } else {
                        asks.remove(qid);
                    }
                }
            }
            "attention_answer" => {
                let superseded = v
                    .get("data")
                    .and_then(|d| d.get("superseded"))
                    .and_then(Value::as_bool)
                    == Some(true);
                let Some(id) = str_field(&v, "item_id") else {
                    continue;
                };
                if !superseded && !answers.contains_key(id) {
                    let at = v
                        .get("ts")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    answers.insert(id.to_string(), (at, v.clone()));
                }
            }
            "attention_delivery" => {
                if let Some(id) = str_field(&v, "item_id") {
                    deliveries.insert(id.to_string(), v.clone());
                }
            }
            _ => {}
        }
    }
    let parse = |ts: &str| -> Option<u64> {
        chrono::DateTime::parse_from_rfc3339(ts)
            .ok()
            .map(|t| t.timestamp().max(0) as u64)
    };
    let mut out: Vec<Answered> = Vec::new();
    for (id, (at, row)) in answers {
        let answer_at = parse(&at);
        let delivery = deliveries.get(&id);
        let delivery_at = delivery
            .and_then(|d| d.get("ts"))
            .and_then(Value::as_str)
            .and_then(parse);
        let until = answer_at.max(delivery_at).map_or(0, |t| t + ttl);
        if until <= now {
            continue;
        }
        // The ask row supplies title, asker and the option texts the answer
        // maps onto; a store-only answer (no ask row) still shows its words.
        let (title, asker, answer_text) = match asks.get(&id) {
            Some(ask) => {
                let item = item_from_question_row(ask, "");
                let text = match (
                    row.get("data").and_then(|d| d.get("option")),
                    row.get("data").and_then(|d| d.get("words")),
                    row.get("data").and_then(|d| d.get("done")),
                ) {
                    (Some(Value::Number(n)), words, _) => {
                        let n = n.as_u64().unwrap_or(0) as usize;
                        let text = item
                            .as_ref()
                            .and_then(|i| i.options.get(n.saturating_sub(1)))
                            .map(|o| o.text.clone())
                            .unwrap_or_else(|| format!("option {n}"));
                        match words {
                            Some(Value::String(w)) if !w.is_empty() => {
                                format!("{text} - notes: {w}")
                            }
                            _ => text,
                        }
                    }
                    (_, Some(Value::String(w)), _) if !w.is_empty() => w.clone(),
                    (_, _, Some(Value::Bool(true))) => "done".to_string(),
                    _ => String::new(),
                };
                (
                    item.as_ref().map(|i| i.title.clone()).unwrap_or_default(),
                    item.as_ref()
                        .and_then(|i| i.asker.as_ref())
                        .map(|a| a.handle.clone()),
                    text,
                )
            }
            None => (String::new(), None, String::new()),
        };
        out.push(Answered {
            id,
            title,
            asker,
            answer: answer_text,
            rung: delivery
                .and_then(|d| d.get("data"))
                .and_then(|d| d.get("rung"))
                .and_then(Value::as_str)
                .map(str::to_string),
            outcome: delivery
                .and_then(|d| d.get("data"))
                .and_then(|d| d.get("outcome"))
                .and_then(Value::as_str)
                .map(str::to_string),
            at: at.clone(),
            until,
        });
    }
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

/// How long a closed or answered item stays on the panel's answered rows
/// after its answer (or its delivery row) landed.
pub const ANSWERED_TTL_S: u64 = 15 * 60;

#[cfg(test)]
#[path = "attention_tests.rs"]
mod tests;
