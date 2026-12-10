//! `fno backlog list <query>`: the node-query door over the shared search
//! grammar (ruling d-069a9fa1: shared CLI behavior lives in this crate,
//! where the grammar and the read model already are). The front door claims
//! the bare group spelling lexically; the saved-set spellings
//! (`list next|ready|...`) stay with the sibling dispatcher's catalog, and
//! everything else in the namespace keeps its handover.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

/// The saved-set actions the sibling catalog maps under the `list` group.
/// A second token naming one of these leaves this door unclaimed.
const SAVED_SET_ACTIONS: &[&str] = &[
    "next",
    "ready",
    "queued",
    "worked",
    "lanes",
    "undispatched",
    "stuck-epics",
    "wave-notes",
];

/// The marks shell-out budget: a slow fno-agent yields no marks, never a
/// slow list (the digest_overlay fail-open posture).
const MARKS_BUDGET_SECS: u64 = 10;

/// Claim the bare `fno backlog list [<query>] [flags]` spelling. Returns the
/// tail after `list`, or `None` to leave the argv with the sibling
/// dispatcher (a saved-set action, or anything that is not `backlog list`).
pub fn classify(args: &[OsString]) -> Option<Vec<String>> {
    if args.first()?.to_str()? != "backlog" || args.get(1)?.to_str()? != "list" {
        return None;
    }
    let third = args.get(2).and_then(|a| a.to_str());
    if third.is_some_and(|t| SAVED_SET_ACTIONS.contains(&t)) {
        return None;
    }
    Some(
        args[2..]
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
    )
}

const LIST_HELP: &str = "Query the node board in the shared search grammar\n\nUsage: fno backlog list [<query>] [flags]\n\nOne query answers once: the matches, the honest total, no caller-side cutting.\n`fno backlog list <action>` (next|ready|queued|worked|lanes|undispatched|\nstuck-epics|wave-notes) is the saved-set spelling and answers elsewhere.\n\nOptions:\n  --json, -J JSON: {\"total\": M, \"showing\": N, \"rows\": [...]} (exit 0 when empty)\n  --count    print only the match count (exit 0 when empty)\n  --limit N  show the first N matches; the totals stay honest\n  -h, --help print help\n\nExit codes: 0 matches (or a --json/--count answer), 1 no matches on the\npretty path or an unreadable graph, 2 usage or query parse error.";

/// One output row: the card the board model derives plus a borrow of the
/// row fields the card does not carry.
struct Hit<'a> {
    card: crate::backlog_model::Card,
    row: Option<&'a crate::node_row::NodeRow>,
    /// The premise mark off the freshness command's batch arm, when the command
    /// answered and the verdict is one the node names (changed,
    /// partly_shipped, shipped). holds and unmeasured carry None.
    stale: Option<(String, String)>,
}

impl Hit<'_> {
    fn json_row(&self) -> Value {
        let (stale, evidence) = match &self.stale {
            Some((v, e)) => (json!(v), json!(e)),
            None => (Value::Null, Value::Null),
        };
        json!({
            "id": self.card.id,
            "number": self
                .row
                .and_then(|r| r.number_label.clone())
                .map(Value::String)
                .unwrap_or(Value::Null),
            "slug": self.card.slug,
            "title": self.card.title,
            "status": self.card.status,
            "column": self.card.column,
            "priority": self.card.priority,
            "size": self.card.size,
            "difficulty": self.row.and_then(|r| r.difficulty.clone()),
            "type": self.card.kind,
            "project": self.card.project,
            "parent": self.card.parent,
            "pr": self.row.and_then(|r| r.pr_number),
            "claimed": self.card.claimed,
            "created_at": self.card.created_at,
            "updated_at": self.card.updated_at,
            "stale": stale,
            "stale_evidence": evidence,
        })
    }

    fn tsv_row(&self) -> String {
        let stale = self.stale.as_ref().map(|(v, _e)| v.as_str()).unwrap_or("-");
        let number = self
            .row
            .and_then(|r| r.number_label.as_deref())
            .unwrap_or("-");
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.card.id,
            number,
            self.card.status.as_ref().map_or("?", |s| s.as_str()),
            self.card.priority.as_deref().unwrap_or("-"),
            self.card.column,
            self.card.parent.as_deref().unwrap_or("-"),
            self.card.title,
            stale,
        )
    }
}

/// The sort read off `Parsed.sort` (the page key with an optional `-`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum SortKey {
    Created,
    Updated,
    Votes,
    Priority,
    Id,
    Title,
    Status,
    Size,
    Lead,
}

fn sort_key(page: &str) -> Option<(SortKey, bool)> {
    // The grammar prefixes `-` for descending.
    let (name, desc) = match page.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (page, false),
    };
    let key = match name {
        "created_at" => SortKey::Created,
        "updated_at" => SortKey::Updated,
        "encounters" => SortKey::Votes,
        "priority" => SortKey::Priority,
        "id" => SortKey::Id,
        "title" => SortKey::Title,
        "status" => SortKey::Status,
        "size" => SortKey::Size,
        "lead" => SortKey::Lead,
        _ => return None,
    };
    Some((key, desc))
}

/// One card's sort value. Numeric keys read numbers; unknown/missing ranks
/// last.
fn sort_value(key: SortKey, hit: &Hit) -> SortValue {
    let card = &hit.card;
    match key {
        SortKey::Votes => SortValue::Num(card.encounters as u64),
        SortKey::Priority => SortValue::Num(
            card.priority
                .as_deref()
                .and_then(|p| p.strip_prefix('p'))
                .and_then(|n| n.parse().ok())
                .unwrap_or(u64::MAX),
        ),
        SortKey::Size => SortValue::Num(match card.size.as_deref() {
            Some("s" | "S") => 0,
            Some("m" | "M") => 1,
            Some("l" | "L") => 2,
            _ => u64::MAX,
        }),
        SortKey::Created => SortValue::Str(card.created_at.clone()),
        SortKey::Updated => SortValue::Str(card.updated_at.clone()),
        SortKey::Id => SortValue::Str(Some(card.id.clone())),
        SortKey::Title => SortValue::Str(Some(card.title.to_lowercase())),
        SortKey::Status => SortValue::Str(card.status.as_ref().map(|s| s.as_str().to_string())),
        SortKey::Lead => SortValue::Str(card.lead.as_ref().map(|l| l.name.to_lowercase())),
    }
}

enum SortValue {
    Str(Option<String>),
    Num(u64),
}

impl SortValue {
    fn cmp(&self, other: &SortValue) -> std::cmp::Ordering {
        match (self, other) {
            (SortValue::Num(a), SortValue::Num(b)) => a.cmp(b),
            (SortValue::Str(a), SortValue::Str(b)) => a.cmp(b),
            // A number never meets a string: keys are single-typed.
            _ => std::cmp::Ordering::Equal,
        }
    }
}

/// A done row's mark is its status, so it never rides the freshness spawn: on
/// a graph that is mostly done rows the batch overran its budget and every
/// row printed unmarked after the wait.
fn done_mark(card: &crate::backlog_model::Card) -> Option<(String, String)> {
    (card.status == Some(crate::node_row::Status::Done))
        .then(|| ("shipped".to_string(), "node status done".to_string()))
}

/// The premise marks for the shown rows, read from the freshness command's
/// batch arm. Fail-open: any spawn, timeout or parse failure returns None
/// and the list answers exactly as before. Node ids are `<prefix>-<hex>`,
/// so comma splitting is safe.
fn stale_marks(ids: &[&str]) -> Option<std::collections::HashMap<String, (String, String)>> {
    if ids.is_empty() {
        return None;
    }
    let mut child = Command::new(crate::digest_overlay::fno_agent_bin())
        .args(["backlog", "freshness", "--ids", &ids.join(",")])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(MARKS_BUDGET_SECS);
    let output = loop {
        match child.try_wait().ok()? {
            Some(_) => {
                break child.wait_with_output().ok()?;
            }
            None => {
                if std::time::Instant::now() >= deadline {
                    child.kill().ok()?;
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    let marks = v.get("marks")?.as_object()?;
    let mut out = std::collections::HashMap::new();
    for (id, m) in marks {
        let verdict = m.get("verdict")?.as_str()?.to_string();
        let evidence = m
            .get("evidence")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        out.insert(id.clone(), (verdict, evidence));
    }
    Some(out)
}

/// The run entry: returns the process exit code.
pub fn run(tail: &[String]) -> i32 {
    let mut json_out = false;
    let mut count_only = false;
    let mut limit: Option<usize> = None;
    let mut query_parts: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < tail.len() {
        match tail[i].as_str() {
            "--help" | "-h" => {
                println!(
                    "{LIST_HELP}\n\n{}",
                    crate::search_query::help_text(crate::search_query::Surface::Node,)
                );
                return 0;
            }
            "--json" | "-J" => json_out = true,
            "--count" => count_only = true,
            "--limit" => {
                i += 1;
                match tail.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(n) => limit = Some(n),
                    None => {
                        eprintln!("fno backlog list: --limit needs a number");
                        return 2;
                    }
                }
            }
            other if other.starts_with("--limit=") => match other["--limit=".len()..].parse() {
                Ok(n) => limit = Some(n),
                Err(_) => {
                    eprintln!("fno backlog list: --limit needs a number");
                    return 2;
                }
            },
            // Everything else is query text: the grammar's negation is a
            // leading `-` on the term (`-s:done`, `-blocked`), so only the
            // exact `--` spellings above are flags.
            other if other.starts_with("--") => {
                eprintln!("fno backlog list: unknown flag {other:?} (--help for usage)");
                return 2;
            }
            other => query_parts.push(other),
        }
        i += 1;
    }
    let query = query_parts.join(" ");
    let now = crate::search_query::now_secs();
    let parsed = match crate::search_query::parse(&query, crate::search_query::Surface::Node, now) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("fno backlog list: {e}");
            return 2;
        }
    };
    let graph = crate::backlog_view::graph_path();
    let mut inputs = match gather_inputs(&graph) {
        Ok(inp) => inp,
        Err(e) => {
            eprintln!("fno backlog list: {e}");
            return 1;
        }
    };
    crate::backlog_model::read_search_sources(&mut inputs, parsed.wants_questions());
    if let Some(err) = &inputs.rows_error {
        eprintln!("fno backlog list: {err}");
        return 1;
    }
    let order = crate::backlog_model::order_of(&inputs);
    let by_ref = crate::backlog_model::board_refs(&inputs);
    let child_counts = crate::backlog_model::child_counts(&inputs);
    let mut hits: Vec<Hit> = Vec::new();
    let mut hidden = crate::backlog_model::Hidden::default();
    for e in &inputs.rows {
        let blocked = crate::backlog_view::has_open_dependency(e, &by_ref);
        let Some(mut card) = crate::backlog_model::card_of(&inputs, e, order, blocked) else {
            continue;
        };
        crate::backlog_model::fill_family(&mut card, &child_counts, &by_ref);
        let off_board = card.column == crate::node_row::KanbanColumn::OffBoard;
        // The empty query keeps the curated default: off-board rows stay out
        // of the listing while `hidden` names what it leaves out. A query
        // that names them (`s:deferred`, `n:<id>`, free text) reaches them
        // like any other row.
        let kept = if query.is_empty() {
            !off_board
        } else {
            let fields = crate::backlog_model::search_fields(
                &inputs,
                &by_ref,
                &card,
                by_ref.get(card.id.as_str()).copied(),
            );
            parsed.keeps(&fields)
        };
        if !kept {
            if off_board {
                match crate::backlog_model::off_board_bucket(&card) {
                    Some("deferred") => hidden.deferred += 1,
                    Some("superseded") => hidden.superseded += 1,
                    Some("roadmap") => hidden.roadmap += 1,
                    _ => {}
                }
                hidden.total += 1;
            }
            continue;
        }
        let row = by_ref.get(card.id.as_str()).copied();
        hits.push(Hit {
            card,
            row,
            stale: None,
        });
    }
    let total = hits.len();
    if let Some(sort) = &parsed.sort {
        if let Some((key, desc)) = sort_key(sort) {
            // Board order breaks ties, so one snapshot answers the same
            // order on every run.
            hits.sort_by(|a, b| {
                let ord = sort_value(key, a).cmp(&sort_value(key, b));
                let ord = if desc { ord.reverse() } else { ord };
                ord.then_with(|| a.card.order.cmp(&b.card.order))
            });
        }
    }
    if count_only {
        println!("{total}");
        return 0;
    }
    // --limit cuts before the marks: the freshness command pays per id, and
    // marking every hit to print a few cost seconds on a 5,800-row graph.
    if let Some(n) = limit {
        hits.truncate(n);
    }
    // The premise marks attach once, before output: the shown ids go to the
    // freshness command's batch arm in one shell-out, and a failure leaves
    // every row unmarked. --count returns above; it shows no rows.
    if !hits.is_empty() {
        for h in hits.iter_mut() {
            h.stale = done_mark(&h.card);
        }
        let ids: Vec<&str> = hits
            .iter()
            .filter(|h| h.stale.is_none())
            .map(|h| h.card.id.as_str())
            .collect();
        if let Some(marks) = stale_marks(&ids) {
            for h in hits.iter_mut().filter(|h| h.stale.is_none()) {
                if let Some((v, e)) = marks.get(h.card.id.as_str()) {
                    h.stale = Some((v.clone(), e.clone()));
                }
            }
        }
    }
    let shown: Vec<&Hit> = hits.iter().collect();
    if json_out {
        let rows: Vec<Value> = shown.iter().map(|h| h.json_row()).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "total": total,
                "showing": rows.len(),
                "hidden": {
                    "total": hidden.total,
                    "deferred": hidden.deferred,
                    "superseded": hidden.superseded,
                    "roadmap": hidden.roadmap,
                },
                "rows": rows,
            }))
            .unwrap_or_else(|_| "[]".to_string())
        );
        return 0;
    }
    if total == 0 {
        eprintln!("fno backlog list: no nodes match the query");
        return 1;
    }
    for h in &shown {
        println!("{}", h.tsv_row());
    }
    if shown.len() < total {
        println!("showing {} of {total}", shown.len());
    }
    if hidden.total > 0 {
        println!(
            "{} hidden off-board (deferred {}, superseded {}, roadmap {}); query s:deferred, s:superseded to list them",
            hidden.total, hidden.deferred, hidden.superseded, hidden.roadmap
        );
    }
    0
}

/// The gather the snapshot door runs: a current-thread runtime over the
/// model's async gather, the role roster read once beside it.
fn gather_inputs(graph: &Path) -> Result<crate::backlog_model::Inputs, String> {
    let now = crate::search_query::now_secs();
    let agents = crate::registry_read::registry_text(&crate::agents_view::registry_path())
        .ok()
        .and_then(|raw| crate::agents_view::derive_rows(&raw, now as u64))
        .map(|rows: Vec<crate::agents_view::RegistryAgent>| {
            rows.iter()
                .filter(|r| !r.exited && r.role_scope.is_some())
                .map(|r| crate::proto::AgentRow {
                    name: r.name.clone(),
                    role_level: r.role_level,
                    role_scope: r.role_scope.clone(),
                    ..Default::default()
                })
                .collect()
        })
        .unwrap_or_default();
    let graph = graph.to_path_buf();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))?;
    // The list prints cards, never the scoreboard, so it skips the flow read.
    Ok(runtime.block_on(crate::backlog_model::gather_with(
        &graph,
        agents,
        crate::backlog_model::FlowRead::Skip,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
        args.iter().map(std::ffi::OsString::from).collect()
    }

    #[test]
    fn the_bare_spelling_claims_and_the_saved_set_does_not() {
        assert_eq!(
            classify(&os(&["backlog", "list"])).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            classify(&os(&["backlog", "list", "--json"])).unwrap(),
            vec!["--json".to_string()]
        );
        assert_eq!(
            classify(&os(&["backlog", "list", "s:ready", "p:high"])).unwrap(),
            vec!["s:ready".to_string(), "p:high".to_string()]
        );
        for action in SAVED_SET_ACTIONS {
            assert!(classify(&os(&["backlog", "list", action])).is_none());
        }
        assert!(classify(&os(&["backlog", "get", "x-1"])).is_none());
        assert!(classify(&os(&["agents", "list"])).is_none());
    }
    fn clone_card() -> crate::backlog_model::Card {
        crate::backlog_model::Card {
            id: "x-1".to_string(),
            number: None,
            slug: None,
            title: "t".to_string(),
            column: crate::node_row::KanbanColumn::Next,
            order: 0,
            rank: None,
            priority: None,
            size: None,
            status: None,
            project: None,
            parent: None,
            kind: None,
            tags: vec![],
            blocked: false,
            claimed: false,
            lead: None,
            live: false,
            audience: None,
            job: vec![],
            why: None,
            done_means: None,
            created_at: None,
            completed_at: None,
            updated_at: None,
            child_count: 0,
            parent_title: None,
            session_ids: vec![],
            encounters: 0,
            encounters_operator: 0,
            encounters_external: 0,
        }
    }

    #[test]
    fn a_marked_row_names_the_verdict_in_json_and_tsv() {
        let mk = |stale: Option<(String, String)>| Hit {
            card: clone_card(),
            row: None,
            stale,
        };
        let marked = mk(Some((
            "partly_shipped".to_string(),
            "a merge on main names x-1- (#9)".to_string(),
        )));
        let row = marked.json_row();
        assert_eq!(row["stale"], json!("partly_shipped"));
        assert_eq!(
            row["stale_evidence"],
            json!("a merge on main names x-1- (#9)")
        );
        let tsv = marked.tsv_row();
        let cols: Vec<&str> = tsv.split('\t').collect();
        assert_eq!(cols.len(), 8);
        assert_eq!(cols.get(7), Some(&"partly_shipped"));
        let unmarked = mk(None);
        assert!(unmarked.json_row()["stale"].is_null());
        let tsv_un_row = unmarked.tsv_row();
        let tsv_un: Vec<&str> = tsv_un_row.split('\t').collect();
        assert_eq!(tsv_un.get(7), Some(&"-"));
    }

    #[test]
    fn a_done_row_is_marked_shipped_without_the_freshness_spawn() {
        let mut card = clone_card();
        card.status = Some(crate::node_row::Status::Done);
        assert_eq!(
            done_mark(&card),
            Some(("shipped".to_string(), "node status done".to_string()))
        );
        card.status = Some(crate::node_row::Status::Ready);
        assert_eq!(done_mark(&card), None);
    }

    #[test]
    fn a_rows_number_prints_in_json_and_tsv() {
        let row = crate::node_row::NodeRow::from_value(json!({"id": "x-1", "_number": "x-5555"}));
        let numbered = Hit {
            card: clone_card(),
            row: Some(&row),
            stale: None,
        };
        assert_eq!(
            numbered.json_row().pointer("/number"),
            Some(&json!("x-5555"))
        );
        let tsv = numbered.tsv_row();
        let cols: Vec<&str> = tsv.split('\t').collect();
        assert_eq!(cols.get(1), Some(&"x-5555"));
        let bare = Hit {
            card: clone_card(),
            row: None,
            stale: None,
        };
        assert_eq!(bare.json_row().pointer("/number"), Some(&Value::Null));
        assert_eq!(bare.tsv_row().split('\t').nth(1), Some("-"));
    }
}
