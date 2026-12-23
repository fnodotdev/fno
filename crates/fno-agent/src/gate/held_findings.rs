//! Which review findings a PR may show. A finding that predates the PR
//! describes code that is live on main, and nobody chose its words for a
//! public reader. So on a public repo an old finding posts as a count, and
//! its text goes to the backlog. The attestation row keeps every finding, so
//! the merge gate counts the same ones as before.
//!
//! The category does not decide: reviewers file security faults as
//! `correctness`, so a rule on the word would hold almost none of them.

use crate::publish_review::Gh;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// The `origin_evidence` prefix of a node filed for one finding. The review
/// lane files under the same key, so neither files a finding twice.
const ORIGIN_PREFIX: &str = "review-finding:";

/// One finding of an attested round, as the posting routes read it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RoundFinding {
    pub(crate) finding_key: Option<String>,
    pub(crate) category: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) pre_existing: Option<bool>,
}

impl RoundFinding {
    /// A row this shape cannot read is held: its age is unknown.
    fn from_row(row: &Value) -> Self {
        serde_json::from_value(row.clone()).unwrap_or(Self {
            pre_existing: Some(true),
            ..Self::default()
        })
    }
}

/// Whether a finding predates the PR. A security finding with no tag counts
/// as old, because nothing proved that this PR brought it.
pub(crate) fn is_old(category: Option<&str>, pre_existing: Option<bool>) -> bool {
    pre_existing.unwrap_or_else(|| is_security(category))
}

pub(crate) fn is_security(category: Option<&str>) -> bool {
    category.is_some_and(|c| c.trim().eq_ignore_ascii_case("security"))
}

#[derive(Deserialize)]
struct RepoFacts {
    private: Option<bool>,
}

/// Only a repo that GitHub names private reads as private. A failed or odd
/// read is false, so the caller holds.
pub(crate) fn repo_is_private(gh: &dyn Gh, cwd: &Path, slug: &str) -> bool {
    let out = gh.run(&["api".to_string(), format!("repos/{slug}")], None, cwd);
    out.ok
        && serde_json::from_str::<RepoFacts>(out.stdout.trim())
            .is_ok_and(|repo| repo.private == Some(true))
}

/// The round's findings as (shown, held). The visibility read runs only when
/// something could be held.
pub(crate) fn split(
    gh: &dyn Gh,
    cwd: &Path,
    slug: &str,
    findings: &[Value],
) -> (Vec<RoundFinding>, Vec<RoundFinding>) {
    let old = |f: &RoundFinding| is_old(f.category.as_deref(), f.pre_existing);
    let all: Vec<RoundFinding> = findings.iter().map(RoundFinding::from_row).collect();
    if !all.iter().any(old) || repo_is_private(gh, cwd, slug) {
        return (all, Vec::new());
    }
    let (held, shown) = all.into_iter().partition(old);
    (shown, held)
}

/// The one line a PR shows for what is held.
pub(crate) fn held_line(count: usize) -> String {
    if count == 1 {
        "1 older finding is held privately.".to_string()
    } else {
        format!("{count} older findings are held privately.")
    }
}

/// File the held findings that no node carries yet, and answer the receipt
/// words. A failed filing never releases the text to the PR. `known` is None
/// when the backlog did not read: filing blind would add a second node. `cwd`
/// is the reviewed checkout. It can be a paired repo, so each node names it:
/// the process directory would file under the caller's project.
pub(crate) fn file_held(
    held: &[RoundFinding],
    reviewed_head: &str,
    cwd: &Path,
    known: Option<BTreeSet<String>>,
    file: &dyn Fn(&[String]) -> std::io::Result<()>,
) -> String {
    let count = held.len();
    let Some(known) = known else {
        return format!("{count} held, NOT filed: the backlog did not read");
    };
    let checkout = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let checkout = checkout.to_string_lossy();
    let mut lost: Vec<String> = Vec::new();
    for finding in held {
        let key = finding.finding_key.as_deref().unwrap_or_default();
        if key.is_empty() {
            lost.push("a finding has no key".to_string());
            continue;
        }
        let origin = format!("{ORIGIN_PREFIX}{key}");
        if known.contains(&origin) {
            continue;
        }
        let summary = finding.summary.as_deref().unwrap_or_default();
        let mut args: Vec<String> = [
            &format!("Older review finding at {key}"),
            "--type",
            "bug",
            "--difficulty",
            "low",
            "--source-kind",
            "from_observation",
            "--origin-evidence",
            &origin,
            "--cwd",
            &checkout,
            "--details",
            &format!(
                "{key}: {summary}\nFound by the review round at {reviewed_head}. It predates that PR, so the PR shows only a count. Keep this text off public pages."
            ),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.extend(crate::backlog::create_cli::machine_filing_args(
            "Track a fault a review found in code that was already on main",
        ));
        if let Err(why) = file(&args) {
            lost.push(why.to_string());
        }
    }
    match lost.first() {
        None => format!("{count} held, filed on the backlog"),
        Some(why) => format!(
            "{count} held, {} NOT filed (the attestation row keeps them): {why}",
            lost.len()
        ),
    }
}

/// `file_held` against this machine's backlog.
pub(crate) fn file_on_backlog(held: &[RoundFinding], reviewed_head: &str, cwd: &Path) -> String {
    // The store that `create_node` writes, so the read sees every filing.
    let graph = crate::backlog::settings::graph_path();
    let known = crate::evals_arm::origin_key_rows(&graph, ORIGIN_PREFIX)
        .ok()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("origin_evidence")?.as_str())
                .map(str::to_string)
                .collect()
        });
    file_held(held, reviewed_head, cwd, known, &file_node)
}

/// The filing door, in process: the parse and birth path of `fno backlog
/// idea`, less its fold offer, as `--separate` asks.
fn file_node(args: &[String]) -> std::io::Result<()> {
    use crate::backlog::create_cli::{create_node, parse_idea, ParsedIdea};
    let idea = match parse_idea(args) {
        ParsedIdea::Args(idea) => idea,
        ParsedIdea::Refusal { message, .. } => return Err(std::io::Error::other(message)),
        ParsedIdea::Help => return Err(std::io::Error::other("the filing did not parse")),
    };
    create_node(&idea.add, &|_| None)
        .map(|_| ())
        .map_err(|refusal| std::io::Error::other(refusal.message))
}
