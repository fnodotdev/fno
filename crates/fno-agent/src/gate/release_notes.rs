//! Release notes for the update modal: one line per merged PR between the
//! installed rev and source HEAD (first-parent merge commits), grouped by
//! user-facing area, with test/docs/ci/chore hidden behind a count. Python's
//! `fno doctor update --check` resolver calls [`run_release_notes`] through
//! the command seam (`fno.rust_binary.command_call`), the same bridge
//! `sandbox_probe` uses: `cli/src/fno` bars new Python, so the notes builder
//! lives here and Python only forwards. The TUI still renders only the
//! payload (Locked Decision 6, installed-fno-staleness.md): it reads these
//! rows out of `fno doctor update --check`'s JSON, never git.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use serde_json::{json, Value};
use std::path::Path;

/// One release-notes line, serde-shaped exactly as the mux modal reads it
/// (crates/fno/src/ui/client/update_menu.rs).
#[derive(serde::Serialize, Clone)]
struct NoteLine {
    pr: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    text: String,
}

/// One area group. Only non-empty groups are emitted.
#[derive(serde::Serialize)]
struct NoteGroup {
    area: &'static str,
    lines: Vec<NoteLine>,
}

const TYPES: [&str; 10] = [
    "feat", "fix", "refactor", "perf", "test", "docs", "ci", "chore", "build", "style",
];
const HIDDEN_TYPES: [&str; 6] = ["test", "docs", "ci", "chore", "build", "style"];
const AREA_ORDER: [&str; 6] = ["mux", "backlog", "agents", "review", "merge", "general"];

/// git in `source`, None on any failure - a failed read degrades the notes,
/// it never fails the update check.
fn git(source: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(source)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The PR number in a GitHub merge-commit subject
/// (`Merge pull request #N from user/branch`).
fn pr_of(subject: &str) -> Option<u64> {
    let rest = subject.strip_prefix("Merge pull request #")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// The first non-empty body line: GitHub puts the PR title there.
fn title_of(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// `type(scope): rest` from a PR title, validated against the known types.
fn split_conventional(title: &str) -> Option<(String, Option<String>, String)> {
    let (head, rest) = title.split_once(": ")?;
    let head = head.trim();
    let (ty, scope) = match (head.find('('), head.ends_with(')')) {
        (Some(i), true) => {
            let ty = head[..i].trim();
            let scope = head[i + 1..head.len() - 1].trim();
            (ty, Some(scope))
        }
        (None, false) => (head, None),
        _ => return None,
    };
    if !TYPES.iter().any(|t| t.eq_ignore_ascii_case(ty)) {
        return None;
    }
    Some((
        ty.to_string(),
        scope.map(str::to_string),
        rest.trim().to_string(),
    ))
}

/// The user-facing area a PR scope lands in; unknown scopes are general.
fn area_of(scope: Option<&str>) -> &'static str {
    let scope = scope.unwrap_or("").split('/').next().unwrap_or("");
    match scope {
        "mux" => "mux",
        "backlog" => "backlog",
        "agents" => "agents",
        "review" | "term" | "lead" => "review",
        "merge" | "pr" => "merge",
        _ => "general",
    }
}

/// `https://github.com/<owner>/<repo>/pull` from the checkout's origin, or
/// None - a missing URL only costs the tap, never the row.
fn origin_pr_url_base(source: &Path) -> Option<String> {
    let url = git(source, &["remote", "get-url", "origin"])?;
    let url = url.trim();
    // ssh `git@github.com:o/r.git` and https `https://github.com/o/r.git`;
    // anything else (a proxy alias, a local path) yields no URL.
    let path = if let Some(rest) = url.strip_prefix("git@") {
        rest.split(':').nth(1)?
    } else {
        let rest = url.strip_prefix("https://")?;
        rest.split_once('/').map(|(_, p)| p)?
    };
    let mut parts = path.trim_end_matches('/').rsplitn(2, '/');
    let repo = parts.next()?.strip_suffix(".git")?;
    let owner = parts.next()?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}/pull"))
}

/// The notes, or `Value::Null` when git could not answer or the range has no
/// parseable merge commits - the modal falls back to the raw changelog.
pub fn build(installed_rev: &str, source: &Path) -> Value {
    // The window: the newest merges only. An install many releases behind
    // could carry hundreds; the modal reads the newest MAX_MERGES and the
    // hidden line names what the window left out.
    let log = match git(
        source,
        &[
            "log",
            "--first-parent",
            "--merges",
            "-n",
            "60",
            "--format=%H%x1f%s%x1f%b%x1e",
            &format!("{installed_rev}..HEAD"),
        ],
    ) {
        Some(log) => log,
        None => return Value::Null,
    };
    let total_merges = git(
        source,
        &[
            "rev-list",
            "--count",
            "--first-parent",
            "--merges",
            &format!("{installed_rev}..HEAD"),
        ],
    )
    .and_then(|c| c.trim().parse::<u64>().ok());
    let url_base = origin_pr_url_base(source);
    let mut visible: Vec<NoteLine> = Vec::new();
    let mut hidden: Vec<NoteLine> = Vec::new();
    let mut meta: Vec<(&'static str, bool)> = Vec::new(); // (area, is_feat) per visible row
    for record in log.split('\x1e') {
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 3 {
            continue;
        }
        let Some(pr) = pr_of(fields[1]) else { continue };
        let title = title_of(fields[2]);
        let conv = split_conventional(&title);
        let text = conv
            .as_ref()
            .map(|(_, _, rest)| rest.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("pull request #{pr}"));
        let line = NoteLine {
            pr,
            url: url_base.as_ref().map(|base| format!("{base}/{pr}")),
            text,
        };
        let Some((ty, scope, _)) = conv else {
            meta.push(("general", false));
            visible.push(line);
            continue;
        };
        let ty = ty.to_lowercase();
        let feat = ty == "feat";
        if HIDDEN_TYPES.contains(&ty.as_str()) {
            hidden.push(line);
        } else {
            meta.push((area_of(scope.as_deref()), feat));
            visible.push(line);
        }
    }
    if visible.is_empty() && hidden.is_empty() {
        return Value::Null;
    }
    // Highlights lead; their groups lose them so no PR shows twice.
    let feat_idx: Vec<usize> = meta
        .iter()
        .enumerate()
        .filter(|(_, (_, feat))| *feat)
        .map(|(i, _)| i)
        .collect();
    let pick: Vec<usize> = if feat_idx.is_empty() {
        (0..visible.len().min(2)).collect()
    } else {
        feat_idx.iter().take(2).copied().collect()
    };
    let highlights: Vec<NoteLine> = pick.iter().map(|&i| visible[i].clone()).collect();
    let mut groups: Vec<NoteGroup> = AREA_ORDER
        .iter()
        .map(|area| NoteGroup {
            area,
            lines: visible
                .iter()
                .enumerate()
                .filter(|(i, _)| meta[*i].0 == *area && !pick.contains(i))
                .map(|(_, line)| line.clone())
                .collect(),
        })
        .collect();
    groups.retain(|g| !g.lines.is_empty());
    let shown = visible.len() + hidden.len();
    let mut hidden = hidden;
    if visible.is_empty() {
        // Nothing user-facing changed: the hidden kinds ARE the release.
        groups = vec![NoteGroup {
            area: "chores",
            lines: hidden.split_off(0),
        }];
    }
    let window = total_merges
        .filter(|total| (*total as usize) > shown)
        .map(|total| format!("newest {shown} of {total} merges shown"));
    let churn = (!hidden.is_empty()).then(|| {
        format!(
            "{} test/docs/ci/chore PR{} hidden",
            hidden.len(),
            if hidden.len() == 1 { "" } else { "s" }
        )
    });
    let hidden_line = match (window, churn) {
        (Some(w), Some(c)) => Some(format!("{w}, {c}")),
        (w, c) => w.or(c),
    };
    json!({
        "highlights": highlights,
        "groups": groups,
        "hidden_line": hidden_line,
    })
}

/// The `release-notes` command: payload `{"installed_rev": ..., "source": ...}`
/// on stdin, `{"notes": <payload|null>}` on stdout. It answers, the caller
/// judges (same posture as sandbox-probe).
pub fn run_release_notes(args: &[String]) -> i32 {
    use std::io::Read;
    let _ = args;
    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        eprintln!("release-notes: bad payload");
        return 2;
    }
    let parsed: Value = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("release-notes: bad payload");
            return 2;
        }
    };
    let notes = match (
        parsed.get("installed_rev").and_then(Value::as_str),
        parsed.get("source").and_then(Value::as_str),
    ) {
        (Some(rev), Some(source)) => build(rev, Path::new(source)),
        _ => Value::Null,
    };
    println!(
        "{}",
        serde_json::to_string(&json!({ "notes": notes })).unwrap_or_else(|_| "{}".into())
    );
    0
}

#[cfg(test)]
#[path = "release_notes_tests.rs"]
mod tests;
