//! The daemon's question sweep: an open question closes when its subject
//! resolves - a terminal node rung, a merged PR the subject names, or a
//! newer ask in the same head family.
//!
//! Every question the fold settles gets one `operator_question_closed` row
//! with an empty answer and the outcome in `reason` (`node-closed: {node}
//! {status}`, `pr-merged: PR {n} merged`, `superseded: {id} re-asks at
//! head {head}`), and one `question_sweep` event logs the count. A
//! user-class ask is its filing node's deliverable, so the sweep never
//! closes it. Graph unreadable closes nothing.
//!
//! A closed node does not settle a question that names a live PR. The sweep
//! moves that question to the node's lead once and leaves it open.
use crate::paths::AgentsHome;
use serde_json::json;
use std::path::{Path, PathBuf};

/// Sweep cadence: hourly, so a question whose subject resolved does not
/// outlive it by much. The interval bounds discovery lag, not freshness.
const QUESTION_SWEEP_INTERVAL_SECS: i64 = 3_600;

static QUESTION_SWEEP_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct Gate<'a>(&'a std::sync::atomic::AtomicBool);
impl Drop for Gate<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The daemon's tick arm: one sweep in flight, off the select loop.
pub fn daemon_tick(home: &AgentsHome, now: i64) {
    use std::sync::atomic::Ordering;
    if !QUESTION_SWEEP_IN_FLIGHT.swap(true, Ordering::SeqCst) {
        let home = home.clone();
        let emitter = crate::events::EventEmitter::new(home.events_jsonl(), "daemon");
        tokio::task::spawn_blocking(move || {
            let _pass = crate::runtime::arm_pass::Pass::enter(
                "question_sweep",
                std::time::Duration::from_secs(QUESTION_SWEEP_INTERVAL_SECS as u64),
            );
            let _gate = Gate(&QUESTION_SWEEP_IN_FLIGHT);
            question_sweep(&home, &emitter, now);
        });
    }
}

/// Sweep the question journals against the graph on a fixed cadence.
pub fn question_sweep(home: &AgentsHome, emitter: &crate::events::EventEmitter, now: i64) -> usize {
    let repo = crate::backlog::settings::daemon_project_root();
    let stamp = || std::fs::read_to_string(home.root().join("question-sweep.stamp")).ok();
    let before = stamp();
    let closed = question_sweep_in_at(
        home,
        emitter,
        now,
        &repo,
        &read_facts_with_prs,
        &LIVE_LADDER,
    );
    // A decision that expired with its node loses its reach copies on the
    // hourly pass (the stamp moved), since no door write marks that moment.
    if stamp() != before {
        crate::backlog::decision_reach::sync();
    }
    closed
}

/// The doors the sweep uses, so a test never wakes a live lead or mails an
/// asker. `mail` answers with the send's exit code.
pub(crate) struct LadderDoors {
    pub on: fn(&Path) -> bool,
    pub place: fn(&Path, Option<&str>, Option<&str>) -> Option<serde_json::Value>,
    pub wake: fn(&serde_json::Value, &str, Option<&str>, &str),
    pub mail: fn(&[String]) -> i32,
    pub merge: MergeRouteDoor,
}

pub(crate) type MergeRouteDoor = fn(
    &AgentsHome,
    &Path,
    Option<&str>,
    Option<&str>,
    &str,
    u64,
) -> crate::question_ladder::MergeRoute;

const LIVE_LADDER: LadderDoors = LadderDoors {
    on: crate::question_ladder::ladder_on,
    place: crate::question_ladder::place,
    wake: crate::question_ladder::wake_holder,
    mail: |argv| crate::outstanding_cmds::mail_send_captured(argv).0 as i32,
    merge: crate::question_ladder::merge_route,
};

/// A head-scoped subject names one commit: its last token, split at the
/// last space or `@`, is 7 to 40 lowercase hex characters with at least one
/// digit. Returns `(family, head)`; the family is the subject without the
/// head. `visual approval PR 7 at 05ea5bcc` yields the family and the sha;
/// `lead-hold-cap` and `visual approval PR 12 at defaced` (hex letters, no
/// digit) yield `None`.
pub(crate) fn head_scoped(subject: &str) -> Option<(&str, &str)> {
    let subject = subject.trim();
    let split = subject.rfind([' ', '@'])?;
    // A separator at the front leaves no family text: `@abcdef1` names a
    // head and nothing else, and an empty family would collide every such
    // subject on a node into one family.
    if split == 0 {
        return None;
    }
    let (family, head) = (&subject[..split], &subject[split + 1..]);
    let lowercase_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    let ok = (7..=40).contains(&head.len())
        && head.bytes().all(lowercase_hex)
        && head.bytes().any(|b| b.is_ascii_digit());
    ok.then_some((family, head))
}

/// Two heads name the same commit when one is a prefix of the other (a
/// short sha and its long form).
pub(crate) fn same_head(a: &str, b: &str) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// What the question fold reads: node statuses, each node's merged PR, and
/// the raw question journals.
#[derive(Default)]
pub(crate) struct RungFacts {
    pub statuses: std::collections::BTreeMap<String, String>,
    /// node id -> title, for the card's node line.
    pub titles: std::collections::BTreeMap<String, String>,
    /// node id -> every merged PR number, primary and additional_prs alike,
    /// only when its merge_status reads merged.
    pub merged_prs: std::collections::BTreeMap<String, Vec<u64>>,
    /// node id -> every PR number it carries, whatever its state.
    pub prs: std::collections::BTreeMap<String, Vec<u64>>,
    /// node id -> (merged PR, `host/owner/repo` of its URL), so a merge
    /// question matches the repo as well as the number.
    pub merged_repos: std::collections::BTreeMap<String, Vec<(u64, String)>>,
    /// node id -> the repo of every PR URL it carries, merged or not.
    pub pr_repos: std::collections::BTreeMap<String, Vec<String>>,
    /// node id -> its project checkout.
    pub node_cwds: std::collections::BTreeMap<String, String>,
    /// cwd -> `host/owner/repo`, for the open merge questions.
    pub repos: std::collections::BTreeMap<String, String>,
    /// (asker cwd, PR) -> open, for the PRs a closing door read. The hot
    /// attention read leaves this empty: an unread PR only keeps a row open.
    pub pr_open: std::collections::BTreeMap<(String, u64), bool>,
    /// canonical question id -> the probe arm's last reading, from the
    /// daemon's `question-probes.json`. A missing or unreadable cache is
    /// an empty map: an unread probe never closes a row.
    pub probes: std::collections::BTreeMap<String, crate::question_probe::ProbeReading>,
    /// question id, or `subject:<subject>` for a subject that is no node id
    /// -> the live decision that answers it.
    pub decided: std::collections::BTreeMap<String, (String, String)>,
    pub raw: std::sync::Arc<str>,
}

impl RungFacts {
    /// Whether two reads found the same status, title and PRs.
    pub(crate) fn same_rungs(&self, other: &Self) -> bool {
        self.statuses == other.statuses
            && self.titles == other.titles
            && self.merged_prs == other.merged_prs
            && self.prs == other.prs
            && self.merged_repos == other.merged_repos
            && self.pr_repos == other.pr_repos
            && self.node_cwds == other.node_cwds
    }
}

/// The live decisions keyed by what they answer: their question id, and
/// their subject when it names no node. An unreadable store answers none.
fn decided_keys() -> std::collections::BTreeMap<String, (String, String)> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(index) = crate::decision_index::default_store_live() else {
        return out;
    };
    // Resolved once: the prefix comes from the config files.
    let seq_prefix = crate::backlog::node_ref::sequential_prefix();
    let s = |r: &serde_json::Value, k: &str| {
        r.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    for row in &index.rows {
        let id = s(row, "decision_id");
        if id.is_empty() {
            continue;
        }
        let ts = s(row, "ts");
        let qid = s(row, "question_id");
        if !qid.is_empty() {
            out.insert(
                crate::numbers::canonical(&qid).to_string(),
                (id.clone(), ts.clone()),
            );
        }
        let subject = s(row, "subject");
        if !subject.is_empty()
            && !crate::law_match::matches_node_id_shape_under(&subject, seq_prefix.as_deref())
        {
            // The store reads in no promised order, so the newest row wins:
            // the fold closes an ask only on a decision newer than the ask.
            let slot = out
                .entry(format!("subject:{subject}"))
                .or_insert((id.clone(), ts.clone()));
            if ts > slot.1 {
                *slot = (id, ts);
            }
        }
    }
    out
}

/// The real reading: graph statuses plus the question journal family.
/// `pub(crate)`: the bell's clear-settled door reads the same facts through
/// the same reader, so the sweep keeps the one graph+journal read.
pub(crate) fn read_closed_rung_facts(cwd: &Path, home: &AgentsHome) -> RungFacts {
    let store = crate::backlog::api::Store::new(&crate::org_board::graph_json_path(cwd));
    let raw = journals_raw(&fno_dir_of(home), cwd);
    with_answers(statuses_of(&store), raw, home)
}

/// Join the raw journals, the probe readings and the live decisions.
pub(crate) fn with_answers(
    mut facts: RungFacts,
    raw: std::sync::Arc<str>,
    home: &AgentsHome,
) -> RungFacts {
    facts.raw = raw;
    facts.probes = crate::question_probe::cache_path_for(home)
        .map(|path| crate::question_probe::load_cache(&path))
        .unwrap_or_default();
    facts.decided = decided_keys();
    facts.repos = crate::merge_ask::repos_of(&facts.raw, &facts.node_cwds);
    facts
}

/// The closing doors' reading: [`read_closed_rung_facts`] plus one REST read
/// for each PR the node-closed rule needs. An unreadable PR stays unread.
pub(crate) fn read_facts_with_prs(cwd: &Path, home: &AgentsHome) -> RungFacts {
    let mut facts = read_closed_rung_facts(cwd, home);
    for (asker_cwd, pr) in crate::needs::prs_to_read(&facts.raw, &facts) {
        if let Some(open) = crate::gc_sweep::gh_pr_is_open(pr, &asker_cwd) {
            facts.pr_open.insert((asker_cwd, pr), open);
        }
    }
    facts
}

/// The fields `statuses_of` reads, straight from the store.
fn status_rows(graph: &Path, ids: Option<Vec<String>>) -> Option<Vec<serde_json::Value>> {
    crate::graph_store::read_rows_where(
        graph,
        &crate::backlog::RowQuery {
            filter: crate::backlog::api::NodeFilter {
                id_in: ids,
                ..Default::default()
            },
            fields: Some(
                [
                    "id",
                    "status",
                    "title",
                    "pr_number",
                    "pr_url",
                    "cwd",
                    "merge_status",
                    "additional_prs",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ),
            with_blockers: true,
            ..Default::default()
        },
    )
    .ok()
}

/// A background caller borrows the shared rows.
/// Every other caller, the closing doors among them, reads the store.
pub(crate) fn statuses_of(store: &crate::backlog::api::Store) -> RungFacts {
    rung_facts(if crate::gc_sweep::graph_snapshot::background() {
        crate::gc_sweep::graph_snapshot::working_rows(&store.graph).ok()
    } else {
        status_rows(&store.graph, None).map(std::sync::Arc::new)
    })
}

/// The rungs of `nodes` alone, read from the store at this moment.
pub(crate) fn statuses_among(cwd: &Path, nodes: &[String]) -> RungFacts {
    let graph = crate::org_board::graph_json_path(cwd);
    rung_facts(status_rows(&graph, Some(nodes.to_vec())).map(std::sync::Arc::new))
}

/// The fields `rung_facts` reads off one graph row.
#[derive(serde::Deserialize)]
struct RungRow {
    id: String,
    status: String,
    title: Option<String>,
    merge_status: Option<String>,
    pr_number: Option<u64>,
    pr_url: Option<String>,
    cwd: Option<String>,
    additional_prs: Option<Vec<LaterPr>>,
}

#[derive(serde::Deserialize)]
struct LaterPr {
    number: Option<u64>,
    url: Option<String>,
    merge_status: Option<String>,
}

fn rung_facts(rows: Option<std::sync::Arc<Vec<serde_json::Value>>>) -> RungFacts {
    let mut facts = RungFacts::default();
    if let Some(rows) = rows {
        for node in rows.iter() {
            let Ok(row) = <RungRow as serde::Deserialize>::deserialize(node) else {
                continue;
            };
            let id = row.id.as_str();
            facts.statuses.insert(id.to_string(), row.status);
            if let Some(title) = row.title {
                facts.titles.insert(id.to_string(), title);
            }
            let prs: Vec<u64> = crate::backlog::node_ref::node_pr_refs(node)
                .into_iter()
                .filter_map(|(pr, _)| u64::try_from(pr).ok())
                .collect();
            if !prs.is_empty() {
                facts.prs.insert(id.to_string(), prs);
            }
            // The stamp is not a rung by itself (a multi-ship node can carry
            // one while work remains); it only feeds the pr-merged rule,
            // which also demands the question name the PR. Later ships ride
            // additional_prs and feed the same rule.
            let repo =
                |url: Option<&str>| url.and_then(crate::merge_grant::qualified_repo_from_pr_url);
            let stamped: Vec<String> = row
                .additional_prs
                .iter()
                .flatten()
                .map(|item| item.url.as_deref())
                .chain([row.pr_url.as_deref()])
                .filter_map(repo)
                .collect();
            facts.pr_repos.insert(id.to_string(), stamped);
            if let Some(cwd) = row.cwd {
                facts.node_cwds.insert(id.to_string(), cwd);
            }
            let mut merged: Vec<(u64, Option<String>)> = Vec::new();
            if row.merge_status.as_deref() == Some("merged") {
                if let Some(pr) = row.pr_number {
                    merged.push((pr, repo(row.pr_url.as_deref())));
                }
            }
            for item in row.additional_prs.into_iter().flatten() {
                if item.merge_status.as_deref() == Some("merged") {
                    if let Some(pr) = item.number {
                        merged.push((pr, repo(item.url.as_deref())));
                    }
                }
            }
            if !merged.is_empty() {
                facts
                    .merged_prs
                    .insert(id.to_string(), merged.iter().map(|(pr, _)| *pr).collect());
                facts.merged_repos.insert(
                    id.to_string(),
                    merged
                        .into_iter()
                        .filter_map(|(pr, repo)| Some((pr, repo?)))
                        .collect(),
                );
            }
        }
    }
    facts
}

/// Append the shared derived-close row for each (question id, reason) pair
/// and return its per-id receipt. The sweep, the clear-settled door and the
/// intake's supersede share this writer: an empty answer, the outcome in
/// `reason`, and `closed_by` naming the writer.
pub(crate) fn close_questions(
    index: &Path,
    settled: &[(String, String)],
    now: i64,
    closed_by: &str,
) -> (Vec<String>, Vec<String>) {
    let mut closed = Vec::new();
    let mut errors = Vec::new();
    for (qid, reason) in settled {
        match crate::provider_cap::append_questions_row(
            index,
            &json!({
                "ts": crate::provider_cap::epoch_to_rfc3339(now),
                "type": "operator_question_closed",
                "source": "daemon",
                "data": {
                    "question_id": qid,
                    "answer": "",
                    "reason": reason,
                    "closed_by": closed_by,
                },
            }),
        ) {
            Ok(()) => closed.push(qid.clone()),
            Err(error) => errors.push(format!("question {qid}: {error}")),
        }
    }
    (closed, errors)
}

fn fno_dir_of(home: &AgentsHome) -> PathBuf {
    home.root()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".fno"))
}

pub(crate) fn journals_raw(fno_dir: &Path, cwd: &Path) -> std::sync::Arc<str> {
    crate::needs::question_journals_raw(&crate::needs::question_journals(fno_dir, cwd))
}
/// Move each held question to its node's lead and wake that lead. A row whose
/// repo turns the ladder off stays where it sits.
fn move_held_questions(
    held: Vec<crate::needs::HeldQuestion>,
    index: &Path,
    now: i64,
    ladder: &LadderDoors,
) -> (Vec<String>, Vec<String>) {
    let mut moved = Vec::new();
    let mut errors = Vec::new();
    let ts = crate::provider_cap::epoch_to_rfc3339(now);
    for mut q in held {
        let cwd = PathBuf::from(q.data["cwd"].as_str().unwrap_or("").trim());
        if !(ladder.on)(&cwd) {
            continue;
        }
        if let Some(data) = q.data.as_object_mut() {
            data.remove("ts");
        }
        let next = (ladder.place)(&cwd, Some(q.node.as_str()), None);
        let row = crate::question_ladder::moved_for_open_pr(
            &json!({"type": "operator_question", "source": "daemon", "data": q.data}),
            next.clone(),
            &format!(
                "node {} reads {}; PR {} is still open",
                q.node, q.status, q.pr
            ),
            &ts,
        );
        match crate::provider_cap::append_questions_row(index, &row) {
            Ok(()) => {
                if let Some(rung) = &next {
                    let question = row["data"]["question"].as_str().unwrap_or("");
                    (ladder.wake)(rung, &q.id, Some(q.node.as_str()), question);
                }
                moved.push(q.id);
            }
            Err(error) => errors.push(format!("move {}: {error}", q.id)),
        }
    }
    (moved, errors)
}

/// Move each merge question off the user's board to a lead. The row takes
/// class `gate-override`, so its holder may rule it.
fn move_merge_questions(
    home: &AgentsHome,
    facts: &RungFacts,
    settled: &[(String, String)],
    index: &Path,
    now: i64,
    ladder: &LadderDoors,
) -> (Vec<String>, Vec<String>) {
    let mut moved = Vec::new();
    let mut errors = Vec::new();
    let ts = crate::provider_cap::epoch_to_rfc3339(now);
    for (qid, mut data) in crate::merge_ask::on_the_users_board(&facts.raw, settled) {
        let Some(pr) = crate::merge_ask::merge_ask(&data) else {
            continue;
        };
        let text = |key: &str| {
            let value = data.get(key).and_then(serde_json::Value::as_str);
            value.unwrap_or("").to_string()
        };
        let cwd = PathBuf::from(text("cwd").trim());
        if !(ladder.on)(&cwd) {
            continue;
        }
        let (node, session, why_user) = (text("node"), text("session_id"), text("why_user"));
        let some = |v: &str| Some(v.to_string()).filter(|v| !v.is_empty());
        let (node, session) = (some(&node), some(&session));
        let crate::question_ladder::MergeRoute::Lead(rung) = (ladder.merge)(
            home,
            &cwd,
            node.as_deref(),
            session.as_deref(),
            &why_user,
            pr,
        ) else {
            continue;
        };
        if let Some(fields) = data.as_object_mut() {
            fields.remove("ts");
            fields.remove("why_user");
            fields.insert("class".into(), json!("gate-override"));
            fields.insert(crate::merge_ask::STAMP.into(), json!(true));
            let context = fields.entry("context").or_insert_with(|| json!({}));
            if let Some(context) = context.as_object_mut() {
                let deadline = crate::provider_cap::epoch_to_rfc3339(now + 86_400);
                for (key, value) in [
                    ("tried", "the sweep moved this merge question to a lead"),
                    ("on_silence", "wait"),
                    ("deadline", deadline.as_str()),
                ] {
                    context.entry(key).or_insert_with(|| json!(value));
                }
            }
        }
        let mut row = crate::question_ladder::climbed(
            &json!({"type": "operator_question", "source": "daemon", "data": data}),
            Some(rung.clone()),
            "a merge is the team's, not the user's",
            &ts,
        );
        let via = row
            .pointer_mut("/data/via")
            .and_then(serde_json::Value::as_array_mut);
        if let Some(hop) = via.and_then(|v| v.last_mut()) {
            hop["action"] = json!(crate::merge_ask::MERGE_HOP);
        }
        match crate::provider_cap::append_questions_row(index, &row) {
            Ok(()) => {
                let question = row["data"]["question"].as_str().unwrap_or("");
                (ladder.wake)(&rung, &qid, node.as_deref(), question);
                moved.push(qid);
            }
            Err(error) => errors.push(format!("move {qid}: {error}")),
        }
    }
    (moved, errors)
}

/// Give back each moved merge question whose route now reads the user, such
/// as on a machine whose last lead is gone for a day.
fn return_merge_questions(
    home: &AgentsHome,
    facts: &RungFacts,
    settled: &[(String, String)],
    index: &Path,
    now: i64,
    ladder: &LadderDoors,
) -> (Vec<String>, Vec<String>) {
    let mut returned = Vec::new();
    let mut errors = Vec::new();
    let ts = crate::provider_cap::epoch_to_rfc3339(now);
    for (qid, mut data) in crate::merge_ask::held_by_a_lead(&facts.raw, settled) {
        let Some(pr) = crate::merge_ask::merge_ask(&data) else {
            continue;
        };
        let text = |key: &str| {
            let value = data.get(key).and_then(serde_json::Value::as_str);
            value.unwrap_or("").to_string()
        };
        let cwd = PathBuf::from(text("cwd").trim());
        if !(ladder.on)(&cwd) || crate::question_ladder::held_far(home, &data, now) {
            continue;
        }
        let some = |v: String| Some(v).filter(|v| !v.is_empty());
        let (node, session) = (some(text("node")), some(text("session_id")));
        let route = (ladder.merge)(home, &cwd, node.as_deref(), session.as_deref(), "", pr);
        if route != crate::question_ladder::MergeRoute::User {
            continue;
        }
        let why = "no lead can take this merge, so it is yours";
        if let Some(fields) = data.as_object_mut() {
            fields.remove("ts");
            fields.remove(crate::merge_ask::STAMP);
            fields.insert("why_user".into(), json!(why));
        }
        let row = crate::question_ladder::climbed(
            &json!({"type": "operator_question", "source": "daemon", "data": data}),
            None,
            why,
            &ts,
        );
        match crate::provider_cap::append_questions_row(index, &row) {
            Ok(()) => returned.push(qid),
            Err(error) => errors.push(format!("return {qid}: {error}")),
        }
    }
    (returned, errors)
}

/// The argv of one scheduler mail, so a pause holds it.
fn scheduler_mail(to: &str, body: String, style_exception: &str) -> Vec<String> {
    vec![
        crate::mail_cli::send_raw::agents_binary(),
        "mail".to_string(),
        "send".to_string(),
        to.to_string(),
        body,
        "--style-exception".to_string(),
        style_exception.to_string(),
        "--from-name".to_string(),
        "fno/questions".to_string(),
        "--origin".to_string(),
        "scheduler".to_string(),
    ]
}

/// Ask the node's lead once whether each stale user-class ask still stands.
/// The ask stays open on the user's board; `question-nudged.json` under the
/// home records each id so a later sweep never repeats the message.
#[allow(clippy::indexing_slicing)]
fn nudge_stale_user_asks(
    home: &AgentsHome,
    emitter: &crate::events::EventEmitter,
    facts: &RungFacts,
    ladder: &LadderDoors,
) {
    let stale = crate::needs::stale_user_asks(&facts.raw, facts);
    let path = home.root().join("question-nudged.json");
    let mut seen: std::collections::BTreeSet<String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut nudged = Vec::new();
    for (qid, data, node) in stale {
        if seen.contains(&qid) {
            continue;
        }
        let field = |k: &str| {
            data.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        let cwd = PathBuf::from(field("cwd").trim());
        let Some(rung) = (ladder.place)(&cwd, Some(node.as_str()), None) else {
            continue;
        };
        let question = field("question");
        let text = format!(
            "node {node} closed while the user still owes {qid}. Does the ask still stand? \
Withdraw it with fno inbox outstanding clear {qid}, or leave it. {question}"
        );
        if crate::question_ladder::rung_elsewhere(&rung) {
            // No wake reaches another machine. Mail does.
            let Some(to) = rung["holder_session"].as_str() else {
                continue;
            };
            let why = "generated notice naming the ask a closed node left open";
            let code = (ladder.mail)(&scheduler_mail(to, text, why));
            if code != 0 && code != crate::mail_receipt::NOT_LANDED_EXIT {
                continue;
            }
        } else {
            (ladder.wake)(&rung, &qid, Some(node.as_str()), &text);
        }
        seen.insert(qid.clone());
        nudged.push(qid);
    }
    if nudged.is_empty() {
        return;
    }
    if let Ok(text) = serde_json::to_string(&seen) {
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("question sweep: {} not written ({e})", path.display());
        }
    }
    if let Err(e) = emitter.emit("question_sweep_nudged", &json!({"ids": nudged})) {
        eprintln!("question sweep: nudge event not recorded ({e})");
    }
}

/// The open asks the readiness fold reads as not ready, each with the asker
/// to mail and the fields it lacks. An ask with no asker on record has
/// nobody to mail and is skipped.
pub(crate) fn not_ready_asks(raw: &str) -> Vec<(String, String, String, Vec<String>)> {
    let mut out: Vec<(String, String, String, Vec<String>)> =
        crate::attention::project(raw, &[], "", 0)
            .into_iter()
            .filter(|i| i.kind == "question" && i.state == "open" && !i.ready)
            .filter_map(|i| {
                let asker = i.asker?;
                let token = asker
                    .session_id
                    .filter(|s| !s.is_empty())
                    .unwrap_or(asker.handle);
                (!token.is_empty()).then_some((i.id, token, i.title, i.missing))
            })
            .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Mail the asker of each not-ready ask once with the fields it lacks. The
/// ask stays open; `question-sent-back.json` records each id a send reached or
/// whose asker is gone, so a later sweep never repeats the message. NOT LANDED
/// counts as sent: that exit means the copy is saved in the asker's mailbox. A
/// send that saved nothing, or timed out, is tried on the next sweep.
fn send_back_not_ready_asks(
    home: &AgentsHome,
    emitter: &crate::events::EventEmitter,
    facts: &RungFacts,
    ladder: &LadderDoors,
) {
    let path = home.root().join("question-sent-back.json");
    let mut seen: std::collections::BTreeSet<String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut sent = Vec::new();
    let mut asker_gone = Vec::new();
    for (qid, token, title, missing) in not_ready_asks(&facts.raw) {
        if seen.contains(&qid) {
            continue;
        }
        let body = format!(
            "Your question {} \"{title}\" is not ready for the user. It lacks: {}. \
It stays open. Re-ask with every field filled: fno inbox outstanding ask.",
            crate::numbers::display(&qid),
            missing.join(", ")
        );
        let why = "generated readiness notice naming the missing question fields";
        let argv = scheduler_mail(&token, body, why);
        match (ladder.mail)(&argv) {
            0 | crate::mail_receipt::NOT_LANDED_EXIT => sent.push(qid.clone()),
            crate::mail_arm::UNKNOWN_HANDLE_EXIT => asker_gone.push(qid.clone()),
            _ => continue,
        }
        seen.insert(qid);
    }
    if sent.is_empty() && asker_gone.is_empty() {
        return;
    }
    if let Ok(text) = serde_json::to_string(&seen) {
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("question sweep: {} not written ({e})", path.display());
        }
    }
    if let Err(e) = emitter.emit(
        "question_sweep_sent_back",
        &json!({"ids": sent, "asker_gone": asker_gone}),
    ) {
        eprintln!("question sweep: sent-back event not recorded ({e})");
    }
}

/// Close each fleet task whose node closed, and return the ids closed.
fn close_tasks(index: &Path, ids: &[String], now: i64, errors: &mut Vec<String>) -> Vec<String> {
    let mut closed = Vec::new();
    for tid in ids {
        match crate::provider_cap::append_questions_row(
            index,
            &json!({
                "ts": crate::provider_cap::epoch_to_rfc3339(now),
                "type": "fleet_task_closed",
                "source": "daemon",
                "data": {
                    "task_id": tid,
                    "reason": "node-closed",
                    "closed_by": "question-sweep",
                },
            }),
        ) {
            Ok(()) => closed.push(tid.clone()),
            Err(error) => errors.push(format!("task {tid}: {error}")),
        }
    }
    closed
}

fn question_sweep_in_at(
    home: &AgentsHome,
    emitter: &crate::events::EventEmitter,
    now: i64,
    cwd: &Path,
    read: &dyn Fn(&Path, &AgentsHome) -> RungFacts,
    ladder: &LadderDoors,
) -> usize {
    let stamp = home.root().join("question-sweep.stamp");
    let last = std::fs::read_to_string(&stamp)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < QUESTION_SWEEP_INTERVAL_SECS {
        return 0;
    }
    let _pass = crate::remote_leads::one_pass();
    let facts = read(cwd, home);
    let settled = crate::needs::settled_questions(&facts.raw, &facts);
    let task_ids = crate::fleet_task::node_closed_task_ids(&facts.raw, &facts.statuses);
    let legacy_ids = crate::fleet_task::legacy_question_ids(&facts.raw);
    let mut tasks_closed: Vec<String> = Vec::new();
    let mut legacy_moved = Vec::new();
    // The reasons travel with the pairs: the fold owns which rule closed a
    // question and says so; this writer only records it.
    let index = crate::provider_cap::questions_path(home);
    let (closed, mut errors) = close_questions(&index, &settled, now, "question-sweep");
    let held = crate::needs::questions_for_the_lead(&facts.raw, &facts, &settled);
    let (mut moved, merge_errors) =
        move_merge_questions(home, &facts, &settled, &index, now, ladder);
    errors.extend(merge_errors);
    let (returned, return_errors) =
        return_merge_questions(home, &facts, &settled, &index, now, ladder);
    errors.extend(return_errors);
    // A merge question a lead holds takes no open-PR move on top.
    let held = held
        .into_iter()
        .filter(|q| !crate::merge_ask::stamped(&q.data) && !moved.contains(&q.id))
        .collect();
    let (held_moved, move_errors) = move_held_questions(held, &index, now, ladder);
    moved.extend(held_moved);
    errors.extend(move_errors);
    nudge_stale_user_asks(home, emitter, &facts, ladder);
    send_back_not_ready_asks(home, emitter, &facts, ladder);
    if settled.is_empty()
        && task_ids.is_empty()
        && legacy_ids.is_empty()
        && moved.is_empty()
        && returned.is_empty()
        && errors.is_empty()
    {
        let _ = emitter.emit(
            "question_sweep",
            &json!({"closed": 0, "tasks_closed": 0, "legacy_moved": 0, "outcome": "none"}),
        );
    } else {
        tasks_closed = close_tasks(&index, &task_ids, now, &mut errors);
        for qid in &legacy_ids {
            match crate::provider_cap::append_questions_row(
                &index,
                &json!({
                    "ts": crate::provider_cap::epoch_to_rfc3339(now),
                    "type": "operator_question_closed",
                    "source": "daemon",
                    "data": {
                        "question_id": qid,
                        // Empty answer for the same reason as node-closed
                        // above: nobody made this decision.
                        "answer": "",
                        "reason": "moved-to-fleet-task",
                        "closed_by": "question-sweep",
                    },
                }),
            ) {
                Ok(()) => legacy_moved.push(qid.clone()),
                Err(error) => errors.push(format!("legacy question {qid}: {error}")),
            }
        }
        let _ = emitter.emit(
            "question_sweep",
            &json!({
                "closed": closed.len(),
                "tasks_closed": tasks_closed.len(),
                "legacy_moved": legacy_moved.len(),
                "moved_to_lead": moved,
                "returned_to_user": returned,
                "outcome": if errors.is_empty() { "closed" } else { "partial" },
                "ids": closed,
                "task_ids": tasks_closed,
                "legacy_ids": legacy_moved,
                "errors": errors,
            }),
        );
    }
    if errors.is_empty() {
        let _ = std::fs::write(&stamp, now.to_string());
    }
    let idle = closed.is_empty() && tasks_closed.is_empty() && legacy_moved.is_empty();
    if idle && moved.is_empty() && returned.is_empty() {
        0
    } else {
        1
    }
}

#[cfg(test)]
#[path = "question_sweep_tests.rs"]
mod tests;
