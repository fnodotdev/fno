//! The lead_settle arm: one pass over the org payload that mails the owning
//! lead when a covered PR settles green and when a covered node merges and
//! closes. It rides the `arm_watch` tick's org read, so the lead arms no
//! watch and relaunches nothing: the daemon is the push half, the check-in
//! beat stays the backstop.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The open-PR listing's row cap. A repo with more open PRs than this
/// answers the covered PRs the listing carries and names the cap in the
/// note; the rest read as absent until the count drops.
const LIST_PR_LIMIT: usize = 200;

/// The listing read's wall-budget floor; load scales it up to the 150s
/// cap, the same shape the org read applies.
const STATUS_READ_BUDGET_S: u64 = 30;

/// One pass's receipt: what the tick row journals.
pub struct SettleOutcome {
    pub mailed: u64,
    pub reads: u64,
    pub note: String,
}

/// The seen key: proof this pass covered the node, so a later beat can see
/// the node leave the fold.
fn seen_key(scope: &str, node: &str) -> String {
    format!("lead_settle_seen:{scope}:{node}")
}

/// The settle key: the send-once token per covered node.
fn settle_key(scope: &str, node: &str) -> String {
    format!("lead_settle:{scope}:{node}")
}

fn head12(head: &str) -> String {
    head.chars().take(12).collect()
}

/// One listed PR's settle fields: what the green pass mails from. Derived
/// with `fno do pr status`'s own pure helpers (`verdict_for`, the settled
/// rule), so the cheap listing cannot drift from the heavy payload's
/// verdict.
struct SettleView {
    settled: bool,
    green: bool,
    head: String,
    ready: bool,
    blockers: String,
}

fn settle_view(row: &Value) -> Option<SettleView> {
    let rollup = row.get("statusCheckRollup")?.as_array()?;
    let (verdict, _, counts) =
        crate::pr_status::verdict_for(&crate::pr_status::generic_ci_rollup(rollup));
    let unsettled = counts.get("unsettled").and_then(Value::as_i64).unwrap_or(0);
    let total = counts.get("total").and_then(Value::as_i64).unwrap_or(0);
    let head = row
        .get("headRefOid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string(); // The listing rides GraphQL, so the merge state arrives UPPERCASE; the
                      // lowercased word is the form the REST payloads and readers expect.
    let state = row
        .get("mergeStateStatus")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let ready =
        row.get("mergeable").and_then(Value::as_str) == Some("MERGEABLE") && state == "clean";
    let blockers = if ready {
        String::new()
    } else if state.is_empty() {
        "merge state unread".to_string()
    } else {
        format!("merge state {state}")
    };
    Some(SettleView {
        settled: verdict != "unknown" && total > 0 && unsettled == 0,
        green: verdict == "green",
        head,
        ready,
        blockers,
    })
}

/// The review seat's half of the green pass: who counts as frontier, which
/// named row to mail, and how.
pub(crate) struct Seat<'a> {
    pub is_frontier: &'a dyn Fn(&str) -> bool,
    pub name: &'a str,
    pub mail: &'a mut dyn FnMut(&str, &str) -> bool,
}

/// The pure pass. `graph` reads one PR's node rows, `list` reads one repo's
/// open-PR listing from a covered node's cwd, and `mail` sends one team
/// mail; all handed in so a test drives the whole pass.
pub(crate) fn evaluate(
    payload: &Value,
    store: &Path,
    graph: &dyn Fn(i64) -> Result<Vec<Value>, String>,
    list: &mut dyn FnMut(&Path) -> Result<Vec<Value>, String>,
    mail: &mut dyn FnMut(&str, &str, bool) -> bool,
    mut seat: Option<Seat>,
    now_unix: u64,
) -> SettleOutcome {
    let mut seat_unreachable = false;
    let mut notes: Vec<String> = Vec::new();
    let mut mailed: u64 = 0;
    let mut reads: u64 = 0;
    let Some(teams) = payload.get("roles").and_then(Value::as_array) else {
        return SettleOutcome {
            mailed: 0,
            reads: 0,
            note: "the org payload carries no roles list".to_string(),
        };
    };
    let mut scopes_seen: Vec<(String, bool)> = Vec::new();
    // (scope, node, pr, cwd) - the covered set this pass answers for.
    let mut covered: Vec<(String, String, i64, PathBuf)> = Vec::new();
    for team in teams {
        let Some(scope) = team.get("scope").and_then(Value::as_str) else {
            continue;
        };
        let Some(fold) = team.get("scope_nodes") else {
            notes.push(format!("team {scope} carries no fold"));
            continue;
        };
        if fold.get("status").and_then(Value::as_str) != Some("ok") {
            let reason = fold
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("the fold did not run");
            notes.push(format!("team {scope} fold unread: {reason}"));
            continue;
        }
        if !scopes_seen.iter().any(|(s, _)| s == scope) {
            // The freed scan runs only when the fold's owners resolved: a
            // transient owner failure nulls every owned field, and reading
            // that as "the node left the fold" would forget keys a good
            // beat needed.
            let owners_ok = fold.get("owned_total").is_some_and(Value::is_number);
            scopes_seen.push((scope.to_string(), owners_ok));
        }
        let Some(nodes) = fold.get("nodes").and_then(Value::as_array) else {
            continue;
        };
        for node in nodes {
            let owned = node.get("owned").and_then(Value::as_bool) == Some(true);
            let pr = node
                .get("pr_number")
                .and_then(Value::as_i64)
                .filter(|pr| *pr > 0);
            let (Some(node_id), Some(pr), Some(cwd)) = (
                node.get("id").and_then(Value::as_str),
                pr,
                node.get("cwd").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !owned {
                continue;
            }
            covered.push((
                scope.to_string(),
                node_id.to_string(),
                pr,
                PathBuf::from(cwd),
            ));
        }
    }
    // The seen stamp covers every covered node, read or not: the freed pass
    // needs the node's PR number the beat it leaves the fold.
    for (scope, node, pr, _) in &covered {
        crate::operator_notice::mark_once(store, &seen_key(scope, node), &pr.to_string());
    }
    // The green pass: one mail per covered PR that settled green at a head
    // this arm has not mailed. One open-PR listing answers every covered
    // PR in the repo, so a covered PR absent from it has left the open set
    // (a merged PR also leaves it; the freed pass answers for that), and a
    // failed listing reads one note, not one per PR.
    let mut listings: HashMap<PathBuf, Option<Vec<Value>>> = HashMap::new();
    for (scope, node, pr, cwd) in &covered {
        let rows = listings.entry(cwd.clone()).or_insert_with(|| {
            reads += 1;
            match list(cwd) {
                Ok(rows) => {
                    if rows.len() >= LIST_PR_LIMIT {
                        notes.push(format!(
                            "the open-PR listing in {} hit its {LIST_PR_LIMIT}-row cap; \
                             covered PRs beyond it read as absent until the count drops",
                            cwd.display()
                        ));
                    }
                    Some(rows)
                }
                Err(reason) => {
                    notes.push(format!(
                        "the open-PR listing in {} unread: {reason}",
                        cwd.display()
                    ));
                    None
                }
            }
        });
        let Some(rows) = rows else { continue };
        let Some(row) = rows
            .iter()
            .find(|row| row.get("number").and_then(Value::as_i64) == Some(*pr))
        else {
            continue;
        };
        let Some(view) = settle_view(row) else {
            continue;
        };
        if !view.settled || !view.green || view.head.is_empty() {
            continue;
        }
        let text = if view.ready {
            format!(
                "PR #{pr} on {node} settled green at {}. GitHub reads it clean.",
                head12(&view.head)
            )
        } else {
            format!(
                "PR #{pr} on {node} settled green at {}. Blockers: {}.",
                head12(&view.head),
                view.blockers
            )
        };
        let token = format!(
            "green:{pr}@{}:{}",
            view.head,
            if view.ready { "ready" } else { "blocked" }
        );
        let key = settle_key(scope, node);
        let scope_for_mail = scope.clone();
        match crate::operator_notice::notify_signal_via(
            store,
            now_unix,
            0,
            &key,
            &token,
            "lead settle",
            &text,
            None,
            // Blockers are the worker's to clear; the ready token mails live.
            || mail(&scope_for_mail, &text, !view.ready),
        ) {
            crate::operator_notice::Verdict::Sent => mailed += 1,
            crate::operator_notice::Verdict::SendFailed => notes.push(format!(
                "PR #{pr} on {node} mail failed; the next beat retries"
            )),
            _ => {}
        }
        let Some(seat) = seat.as_mut() else { continue };
        let lane = match graph(*pr) {
            Ok(rows) => {
                let own: Vec<Value> = rows
                    .into_iter()
                    .filter(|row| crate::announce::row_str(row, "id") == Some(node.as_str()))
                    .collect();
                crate::frontier_review::author_lane(&own, seat.is_frontier)
            }
            Err(_) => continue,
        };
        if lane == crate::frontier_review::AuthorLane::Frontier {
            continue;
        }
        let seat_text = format!(
            "frontier review owed: PR #{pr} on {node} in {} settled green at {} ({}); run /fno:review {pr} --comment from that directory",
            cwd.display(),
            head12(&view.head),
            lane.label()
        );
        let seat_key = format!("review_seat:{scope}:{node}");
        let seat_token = format!("{pr}@{}", view.head);
        match crate::operator_notice::notify_signal_via(
            store,
            now_unix,
            0,
            &seat_key,
            &seat_token,
            "review seat",
            &seat_text,
            None,
            || (seat.mail)(seat.name, &seat_text),
        ) {
            crate::operator_notice::Verdict::Sent => mailed += 1,
            crate::operator_notice::Verdict::SendFailed if !seat_unreachable => {
                seat_unreachable = true;
                notes.push(format!(
                    "review seat {} unreachable; owed reviews wait for its backstop beat",
                    seat.name
                ));
            }
            _ => {}
        }
    }
    // The freed pass: a node this arm saw covered whose scope still folds but
    // which left the covered set. Its graph row decides whether it merged.
    for (scope, owners_ok) in &scopes_seen {
        if !owners_ok {
            notes.push(format!(
                "team {scope} owners unread; the freed scan keeps its keys"
            ));
            continue;
        }
        let still: Vec<&str> = covered
            .iter()
            .filter(|(s, _, _, _)| s == scope)
            .map(|(_, n, _, _)| n.as_str())
            .collect();
        let prefix = format!("lead_settle_seen:{scope}:");
        for key in crate::operator_notice::keys_with_prefix(store, &prefix) {
            let Some(node) = key.rsplit_once(':').map(|(_, node)| node.to_string()) else {
                continue;
            };
            if still.contains(&node.as_str()) {
                continue;
            }
            let Some(pr) = crate::operator_notice::stored_token(store, &key)
                .and_then(|token| token.parse::<i64>().ok())
            else {
                // A key with no readable PR can never resolve; drop it.
                crate::operator_notice::forget_at(store, &key);
                continue;
            };
            match graph(pr) {
                Err(reason) => {
                    notes.push(format!("PR #{pr} on {node} graph unread: {reason}"));
                }
                Ok(rows) => {
                    let closed = rows
                        .iter()
                        .find(|row| row.get("id").and_then(Value::as_str) == Some(node.as_str()))
                        .map(|row| {
                            row.get("status").and_then(Value::as_str) == Some("done")
                                || row.get("merge_status").and_then(Value::as_str) == Some("merged")
                        })
                        .unwrap_or(false);
                    if !closed {
                        // The row reads any other status: the node is no
                        // longer this arm's business.
                        crate::operator_notice::forget_at(store, &key);
                        crate::operator_notice::forget_at(store, &settle_key(scope, &node));
                        continue;
                    }
                    let text = format!(
                        "PR #{pr} on {node} merged and the node closed. Plan the next dispatch."
                    );
                    let key_settle = settle_key(scope, &node);
                    let scope_for_mail = scope.clone();
                    match crate::operator_notice::notify_signal_via(
                        store,
                        now_unix,
                        0,
                        &key_settle,
                        &format!("freed:{pr}"),
                        "lead settle",
                        &text,
                        None,
                        || mail(&scope_for_mail, &text, true),
                    ) {
                        crate::operator_notice::Verdict::Sent => {
                            mailed += 1;
                            crate::operator_notice::forget_at(store, &key);
                            crate::operator_notice::forget_at(store, &key_settle);
                        }
                        crate::operator_notice::Verdict::Deduped => {
                            crate::operator_notice::forget_at(store, &key);
                            crate::operator_notice::forget_at(store, &key_settle);
                        }
                        crate::operator_notice::Verdict::SendFailed
                        | crate::operator_notice::Verdict::RateHeld => {
                            // Keep the seen key: the next beat retries.
                            notes.push(format!(
                                "PR #{pr} on {node} mail failed; the next beat retries"
                            ));
                        }
                    }
                }
            }
        }
    }
    // A scope that left the payload takes its keys with it, the same cleanup
    // the team alarm's clocks get.
    for key in crate::operator_notice::keys_with_prefix(store, "lead_settle_seen:") {
        let departed = key
            .strip_prefix("lead_settle_seen:")
            .and_then(|rest| rest.split(':').next())
            .is_some_and(|scope| !scopes_seen.iter().any(|(s, _)| s == scope));
        if departed {
            crate::operator_notice::forget_at(store, &key);
        }
    }
    for key in crate::operator_notice::keys_with_prefix(store, "lead_settle:") {
        let departed = key
            .strip_prefix("lead_settle:")
            .and_then(|rest| rest.split(':').next())
            .is_some_and(|scope| !scopes_seen.iter().any(|(s, _)| s == scope));
        if departed {
            crate::operator_notice::forget_at(store, &key);
        }
    }
    SettleOutcome {
        mailed,
        reads,
        note: notes.join("; "),
    }
}

/// The daemon-facing pass over the org payload the arm_watch tick already
/// read. Every child is bounded; a failed read or send names itself in the
/// note and never mails a half answer. One open-PR listing per covered
/// repo answers every settle question in one bounded gh spawn, and the
/// mail leg is the in-process `lead_mail::send` - the daemon appends the
/// durable envelope itself, so no mail child runs at all.
pub fn run(payload: &Value, config_cwd: &Path, now_unix: u64) -> SettleOutcome {
    let store = crate::operator_notice::notify_signals_path();
    let graph_path = crate::org_board::scope::graph_json_path(config_cwd);
    let graph = |pr: i64| -> Result<Vec<Value>, String> {
        crate::graph_store::read_pr_rows(&graph_path, Some(pr)).map_err(|e| e.to_string())
    };
    // The same load-scaled shape the org read uses: a starved machine's
    // read dies at a fixed bound every beat, and the pass mails nothing
    // while the arm reads error.
    let status_budget_s = crate::bounded_cmd::load_scaled_budget_s(STATUS_READ_BUDGET_S, 150);
    let limit = LIST_PR_LIMIT.to_string();
    let fields = "number,headRefOid,statusCheckRollup,mergeable,mergeStateStatus";
    let mut list = |cwd: &Path| -> Result<Vec<Value>, String> {
        let args = [
            "pr",
            "list",
            "--state",
            "open",
            "--limit",
            limit.as_str(),
            "--json",
            fields,
        ];
        let out = crate::loopcheck::bounded_read(
            std::ffi::OsStr::new("gh"),
            &args,
            cwd,
            "lead-settle listing",
            std::time::Duration::from_secs(status_budget_s),
        )
        .map_err(|error| crate::loopcheck::bounded_read_diagnostic("lead-settle", &error))?;
        if !out.status.success() {
            return Err(format!(
                "gh pr list failed: {}",
                String::from_utf8_lossy(&out.stderr_tail).trim()
            ));
        }
        serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("the open-PR listing did not parse: {e}"))
    };
    let mut mail = |scope: &str, text: &str, routine: bool| -> bool {
        let urgency = if routine {
            crate::lead_mail::Urgency::Inform
        } else {
            crate::lead_mail::Urgency::Act
        };
        crate::lead_mail::send_to_scope(urgency, crate::lead_mail::SETTLE_SENDER, scope, text)
    };
    let seat_name = crate::frontier_review::seat_name(config_cwd);
    let is_frontier = |model: &str| crate::frontier_review::is_frontier(config_cwd, model);
    let mut seat_mail = |name: &str, text: &str| -> bool {
        crate::lead_mail::send_to_live_name(crate::lead_mail::SETTLE_SENDER, name, text).is_ok()
    };
    let seat = (crate::frontier_review::mode(config_cwd) != crate::frontier_review::Mode::Off)
        .then_some(Seat {
            is_frontier: &is_frontier,
            name: &seat_name,
            mail: &mut seat_mail,
        });
    evaluate(
        payload, &store, &graph, &mut list, &mut mail, seat, now_unix,
    )
}

#[cfg(test)]
#[path = "lead_settle_tests.rs"]
mod tests;
