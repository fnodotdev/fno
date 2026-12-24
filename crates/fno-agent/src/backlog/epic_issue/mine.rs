//! A teammate's side of a shared epic: file the nodes it claimed.
//!
//! Each owner line on the epic issue ends with a hidden id marker. A teammate
//! who claimed lines with `/claim` runs `fno backlog import-requests --epic <n>`.
//! The import reads the issue body, keeps the open lines that name the
//! teammate's own login, and files each as a local node under the owner's id.
//! The PR's `Fixes <id>` line then names the owner's node too, and no id map
//! exists. Dry run by default. A local row that already holds an id is never
//! overwritten.

use super::{is_login, CLOSE_MARKER, ID_MARKER_CLOSE, ID_MARKER_OPEN, OPEN_MARKER};
use crate::backlog::requests::safe_title;
use crate::backlog::row_facts::RowFacts;
use crate::tracker::github::GitHubTracker;
use crate::tracker::Tracker;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const OPEN_BOX: &str = "- [ ] ";
const DONE_BOX: &str = "- [x] ";

pub(crate) struct Args<'a> {
    pub(crate) project: &'a str,
    pub(crate) repo: &'a str,
    pub(crate) number: i64,
    pub(crate) cwd: &'a str,
    pub(crate) apply: bool,
    pub(crate) json: bool,
}

struct Ctx<'a> {
    repo: &'a str,
    number: i64,
    project: &'a str,
    cwd: &'a str,
    login: &'a str,
}

impl Ctx<'_> {
    fn evidence(&self) -> String {
        format!("github:{}#{}", self.repo, self.number)
    }
}

/// One owner line of the checklist, read back.
#[derive(Debug, PartialEq)]
struct Line {
    id: String,
    title: String,
    handle: Option<String>,
    done: bool,
    stale: bool,
}

/// The shape of a minted node id: a short lowercase prefix, a dash, and 4 to 8
/// hex digits. The id comes from an issue body and becomes a row id, which
/// reaches file names, so nothing looser than a minted id gets through.
fn is_node_id(id: &str) -> bool {
    let Some((prefix, hex)) = id.split_once('-') else {
        return false;
    };
    prefix.starts_with(|c: char| c.is_ascii_lowercase())
        && prefix.len() <= 8
        && prefix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && (4..=8).contains(&hex.len())
        && hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A contributor line has no marker, so it reads back as `None`. The visible
/// tail is `title · @handle · #PR · stale`, each part optional but in that
/// order, so the parts come off the right end one at a time. The title may
/// hold ` · ` itself.
fn parse_line(raw: &str) -> Option<Line> {
    let raw = raw.trim();
    let (done, rest) = match (raw.strip_prefix(OPEN_BOX), raw.strip_prefix(DONE_BOX)) {
        (Some(rest), _) => (false, rest),
        (_, Some(rest)) => (true, rest),
        _ => return None,
    };
    let (visible, tail) = rest.rsplit_once(ID_MARKER_OPEN)?;
    let id = tail.strip_suffix(ID_MARKER_CLOSE)?;
    if !is_node_id(id) {
        return None;
    }
    let mut visible = visible.trim_end();
    let mut stale = false;
    if let Some(v) = visible.strip_suffix(" · stale") {
        stale = true;
        visible = v;
    }
    if let Some((v, pr)) = visible.rsplit_once(" · #") {
        if !pr.is_empty() && pr.bytes().all(|b| b.is_ascii_digit()) {
            visible = v;
        }
    }
    let mut handle = None;
    if let Some((v, h)) = visible.rsplit_once(" · @") {
        if is_login(h) {
            handle = Some(h.to_string());
            visible = v;
        }
    }
    // The body is a public page anyone with write access can edit, and a node
    // title reaches agent prompts: only the safe characters get through.
    let title = safe_title(&visible.replace("&lt;", "<"));
    (!title.is_empty()).then(|| Line {
        id: id.to_string(),
        title,
        handle,
        done,
        stale,
    })
}

/// The text between the checklist markers.
fn checklist_of(body: &str) -> Option<&str> {
    let open = body.find(OPEN_MARKER)? + OPEN_MARKER.len();
    let close = open + body[open..].find(CLOSE_MARKER)?;
    Some(&body[open..close])
}

#[derive(Debug, Default)]
struct Outcome {
    filed: usize,
    skipped: usize,
    receipt: Vec<String>,
}

impl Outcome {
    fn skip(&mut self, id: &str, why: &str) {
        self.skipped += 1;
        self.receipt.push(format!("skipped {id}: {why}"));
    }
}

fn mirror_row(id: &str, title: &str, ctx: &Ctx) -> Value {
    json!({
        "id": id,
        "title": title,
        "details": format!(
            "Claimed on https://github.com/{repo}/issues/{n} by {login}. The id is the owner's, so a `Fixes {id}` line in the PR names the owner's node too. Filed by `fno backlog import-requests --epic {n}`.",
            repo = ctx.repo, n = ctx.number, login = ctx.login,
        ),
        "type": "feature",
        // A row with no plan reads as an idea: every graph write that
        // supplies plan data re-derives it, so a stored `ready` would not last.
        "status": "idea",
        "priority": "p2",
        "domain": "code",
        "project": ctx.project,
        "cwd": ctx.cwd,
        "parent": Value::Null,
        "epic_issue": ctx.number,
        "source_kind": "from_observation",
        "request_origin": "unknown",
        "origin_evidence": ctx.evidence(),
        "public": false,
        "blocks_everything": false,
        "created_at": crate::graph_store::now_isoformat(),
    })
}

/// File each of the login's live lines that has no local row. Pure over
/// `rows`, so the dry run answers from the body the apply writes.
fn file_lines(rows: &mut Vec<Value>, checklist: &str, ctx: &Ctx) -> Outcome {
    let mut out = Outcome::default();
    let evidence = ctx.evidence();
    for line in checklist.lines().filter_map(parse_line) {
        let mine = line
            .handle
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(ctx.login));
        if !mine {
            continue;
        }
        let id = line.id.as_str();
        if line.done {
            out.skip(id, "the line is done");
            continue;
        }
        if line.stale {
            out.skip(
                id,
                "the claim went stale; comment /claim on the issue again",
            );
            continue;
        }
        if let Some(row) = rows.iter().find(|r| RowFacts::id_of(r) == Some(id)) {
            let held = row
                .get("origin_evidence")
                .and_then(Value::as_str)
                .unwrap_or("none");
            if held == evidence {
                out.skip(id, "already filed");
            } else {
                out.skip(
                    id,
                    &format!(
                        "a local node already holds this id, with origin_evidence {held} and not {evidence}; rename or remove that node first"
                    ),
                );
            }
            continue;
        }
        let mut title = line.title.clone();
        if crate::backlog::title_gate::refusal_message(id, &title).is_some() {
            title = format!("Claimed {id} on {}#{}", ctx.repo, ctx.number);
        }
        rows.push(mirror_row(id, &title, ctx));
        out.filed += 1;
        out.receipt.push(format!("filed {id}: {title}"));
    }
    out
}

fn import(gh: &GitHubTracker, graph: &Path, ctx: &Ctx, apply: bool) -> Result<Outcome, String> {
    let issue = gh
        .read(&format!("{}#{}", ctx.repo, ctx.number))
        .map_err(|e| e.to_string())?;
    let body = issue.details.unwrap_or_default();
    let Some(checklist) = checklist_of(&body) else {
        return Err(format!(
            "{}#{} carries no fno checklist; the owner has not shared that epic",
            ctx.repo, ctx.number
        ));
    };
    if !apply {
        let mut rows = crate::graph_store::read_rows_strict(graph)
            .map_err(|e| format!("graph read failed: {e}"))?;
        return Ok(file_lines(&mut rows, checklist, ctx));
    }
    let mut outcome = Outcome::default();
    crate::graph_store::mutate_rows(graph, WRITE_TIMEOUT, None, None, |rows| {
        outcome = file_lines(rows, checklist, ctx);
        Ok(outcome.filed > 0)
    })
    .map_err(|e| format!("graph write failed: {e}"))?;
    Ok(outcome)
}

fn print(out: &Outcome, apply: bool, json: bool) {
    if json {
        let results: Vec<Value> = out.receipt.iter().map(|l| json!({"line": l})).collect();
        let doc = json!({
            "dry_run": !apply, "filed": out.filed, "skipped": out.skipped, "results": results,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }
    for line in &out.receipt {
        println!("{line}");
    }
    let state = if apply { "imported" } else { "dry run" };
    println!("{state}: {} filed, {} skipped", out.filed, out.skipped);
    if !apply {
        println!("dry run: nothing was written; pass --apply to import");
    }
}

pub(crate) fn run(args: &Args) -> i32 {
    let Some(login) = crate::gh_login::current() else {
        eprintln!(
            "requests: --epic could not read your GitHub login from gh. A GH_TOKEN or GITHUB_TOKEN variable hides it: unset the variable for this command, or run `gh auth login`"
        );
        return 1;
    };
    let ctx = Ctx {
        repo: args.repo,
        number: args.number,
        project: args.project,
        cwd: args.cwd,
        login: &login,
    };
    let graph = crate::backlog::settings::graph_path();
    match import(&GitHubTracker::from_env(), &graph, &ctx, args.apply) {
        Ok(out) => {
            print(&out, args.apply, args.json);
            0
        }
        Err(e) => {
            eprintln!("requests: {e}");
            1
        }
    }
}

#[cfg(test)]
#[path = "mine_tests.rs"]
mod tests;
