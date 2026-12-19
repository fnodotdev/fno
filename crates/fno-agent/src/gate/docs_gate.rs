//! The docs gate: a PR that changes what a user sees or types names its doc.
//! Until 2026-10-30 the rule was prose only, so user-facing PRs merged with
//! no doc. `fno do pr create` prints a notice and creates the PR. The merge
//! door warns when the changed files touch a user surface and
//! the PR body carries no `Docs:` line naming the doc PR or file, or the
//! `Docs: none, <reason>` escape. The text names the two skills that
//! write and check the doc (fno-doc-writing, asd-ste100).
//!
//! A changed doc file is its own Docs line: when the diff itself carries a
//! `.md`/`.mdx` surface file, the PR changed the doc, so a body token
//! naming it is circular and the gate passes without one.
//!
//! A Rust source change is also a user surface when its added lines declare
//! a flag or command (a clap attribute, a `"--flag"` literal) or print to
//! the user, so a flag added in a file no list names still asks for its doc.
//!
//! A user surface is `merge.visual_paint_paths` (read live, so a project's
//! render surface counts) plus the built-in list below. The built-in list
//! names footnote's own layout, so it arms only where the mux client tree
//! exists; any other project stays disarmed and spends no changed-file read.

use crate::authorized_merge::{Blocker, BlockerClass, PrFacts};
use crate::merge_gates::GateReads;
use std::path::Path;

const BUILTIN_DOCS_SURFACE_PATHS: &[&str] = &[
    // CLI help text: the clap command tables and the legacy Python CLI tree.
    "crates/fno/src/cli_args.rs",
    "crates/fno-agent/src/cli_args.rs",
    "cli/src/fno/**",
    // Config keys: the resolved schema and its doctor.
    "crates/fno-agent/src/spawn/agents_config.rs",
    "crates/fno/src/config/config_doctor/**",
    "crates/fno/config_schema.json",
    "crates/fno/src/config/config_cli/model/fields.json",
    // Setup and the wizard a new user walks through.
    "crates/fno/src/setup/**",
    // Account switching and login a user types.
    "crates/fno-agent/src/spawn/accounts/**",
    "crates/fno-agent/src/runtime/claude_vault.rs",
    // Skill, agent and command descriptions users read.
    "skills/**",
    "agents/**",
    "commands/**",
    // Hooks a user sees fire.
    "hooks/**",
];
const BUILTIN_DOCS_SURFACE_ANCHOR: &str = "crates/fno/src/ui/client";
const CLI_SOURCE_ROOTS: &[&str] = &["crates/fno/src/", "crates/fno-agent/src/"];
const CLI_ADDED_LINE_MARKERS: &[&str] = &[
    "#[arg(",
    "#[command(",
    "#[clap(",
    "#[value(",
    "#[group(",
    "println!(",
    "print!(",
    "eprintln!(",
    "eprint!(",
];

fn builtin_armed(cwd: &Path) -> bool {
    let root = crate::paths::canonical_repo_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    root.join(BUILTIN_DOCS_SURFACE_ANCHOR).is_dir()
}

fn is_cli_source(path: &str) -> bool {
    path.ends_with(".rs")
        && CLI_SOURCE_ROOTS.iter().any(|r| path.starts_with(r))
        && !crate::merge_gates::is_test_path(path)
}

fn line_declares_cli_surface(added: &str) -> bool {
    let t = added.trim();
    if t.starts_with("//") {
        return false;
    }
    CLI_ADDED_LINE_MARKERS.iter().any(|m| t.contains(m))
        || t.match_indices("\"--")
            .any(|(i, _)| t[i + 3..].starts_with(|c: char| c.is_ascii_lowercase()))
}

/// True when a file's patch adds a flag, a command attribute or a printed
/// line. `patch` is the hunk text GitHub or `git diff` carries for the file.
pub fn patch_declares_cli_surface(path: &str, patch: &str) -> bool {
    is_cli_source(path)
        && patch
            .lines()
            .filter_map(|l| l.strip_prefix('+'))
            .any(line_declares_cli_surface)
}

/// The source files a full `git diff` text changes in a way a user sees.
pub fn diff_declares_cli_surface(diff: &str) -> Vec<String> {
    let mut hits: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            current = Some(path.to_string());
        } else if line.starts_with("+++") {
            current = None;
        } else if let (Some(path), Some(added)) = (&current, line.strip_prefix('+')) {
            if is_cli_source(path) && line_declares_cli_surface(added) && !hits.contains(path) {
                hits.push(path.clone());
            }
        }
    }
    hits
}

/// The changed files that touch a user surface by path or by content, the
/// content read from `git diff -U0 <spec>` for each spec. A failed git read
/// leaves the path answer standing.
pub fn surface_files_with_diff(files: &[String], specs: &[String], cwd: &Path) -> Vec<String> {
    let mut touched = surface_files(files, cwd);
    if !builtin_armed(cwd) {
        return touched;
    }
    for spec in specs {
        let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--no-ext-diff", "-U0", spec])
            .current_dir(cwd)
            .stderr(std::process::Stdio::null())
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        for f in diff_declares_cli_surface(&String::from_utf8_lossy(&out.stdout)) {
            if !touched.contains(&f) {
                touched.push(f);
            }
        }
    }
    touched
}

/// The paths whose changed files demand a `Docs:` line: the configured
/// paint surface plus the built-in user-surface list where this checkout
/// carries the mux client tree.
pub fn user_surface_paths(cwd: &Path) -> Vec<String> {
    let mut paths = crate::agents_config::visual_paint_paths(cwd);
    if builtin_armed(cwd) {
        paths.extend(BUILTIN_DOCS_SURFACE_PATHS.iter().map(|p| (*p).to_string()));
    }
    paths
}

/// The changed files that touch a user surface.
pub fn surface_files(files: &[String], cwd: &Path) -> Vec<String> {
    let patterns = user_surface_paths(cwd);
    files
        .iter()
        .filter(|f| crate::merge_gates::path_matches_paint(f, &patterns))
        .cloned()
        .collect()
}

/// The body's `Docs:` value, when some line carries one with content.
fn docs_value(body: &str) -> Option<String> {
    body.lines()
        .find_map(|line| {
            let t = line.trim();
            t.strip_prefix("Docs:")
                .or_else(|| t.strip_prefix("docs:"))
                .map(str::trim)
                .filter(|v| !v.is_empty())
        })
        .map(String::from)
}

/// Strip the punctuation and the backticks around a token: ``(`next.mdx`),``.
fn trim_token(t: &str) -> &str {
    t.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '(' | ')' | '[' | ']' | ',' | ';' | ':' | '.' | '"' | '\''
        )
    })
}

/// True when a value points at a doc: a `#<n>` PR ref, `PR <n>`, a URL, or a
/// path or markdown file name. Trailing punctuation never hides the doc. A
/// bare word such as `owed` or `todo` points at none.
fn value_points_at_doc(value: &str) -> bool {
    let tokens: Vec<&str> = value.split_whitespace().map(trim_token).collect();
    tokens.iter().enumerate().any(|(i, t)| {
        t.contains("://")
            || t.ends_with(".md")
            || t.ends_with(".mdx")
            || t.split('#')
                .skip(1)
                .any(|n| n.chars().next().is_some_and(|c| c.is_ascii_digit()))
            || (t.eq_ignore_ascii_case("pr")
                && tokens
                    .get(i + 1)
                    .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
    })
}

/// True when the body names its doc: a doc PR or file, or the
/// `Docs: none, <reason>` escape with a reason. A bare `Docs: none` lacks
/// the reason, and a value naming no doc (`Docs: owed`) does not pass.
pub fn body_names_doc(body: &str) -> bool {
    let Some(value) = docs_value(body) else {
        return false;
    };
    if value == "none" {
        return false;
    }
    match value.strip_prefix("none,") {
        Some(reason) => !reason.trim().is_empty(),
        None => value_points_at_doc(&value),
    }
}

/// The PR a `Docs:` line names, with its number and the repo slug
/// canonicalized against the rename aliases (None for a same-repo PR or
/// `PR <n>`). None when the line escapes with a reason, names a
/// `.md`/`.mdx` path, or names no PR. Without a readable alias store the
/// verbatim slug stands.
pub fn docs_pr_ref(body: &str, cwd: Option<&Path>) -> Option<(Option<String>, i64)> {
    let value = docs_value(body)?;
    if value == "none" || value.starts_with("none,") {
        return None;
    }
    let mut prev_pr = false;
    for token in value.split_whitespace() {
        let t = trim_token(token);
        if t.eq_ignore_ascii_case("pr") {
            prev_pr = true;
            continue;
        }
        if let Some((prefix, n)) = t.rsplit_once('#') {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && n.parse::<i64>().is_ok() {
                let slug = canonical_slug((!prefix.is_empty()).then(|| prefix.to_string()), cwd);
                return Some((slug, n.parse().unwrap_or_default()));
            }
        }
        if prev_pr && !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
            return Some((None, t.parse().unwrap_or_default()));
        }
        if t.contains("://") {
            let slug = crate::backlog::pr_link::repo_slug_from_url(Some(t));
            let number = crate::backlog::pr_link::pr_number_from_url(Some(t));
            if let (Some(slug), Some(number)) = (slug, number) {
                return Some((canonical_slug(Some(slug), cwd), number));
            }
        }
    }
    None
}

/// The slug under the rename aliases, read from the caller's config and
/// cache rows; a miss keeps the verbatim slug.
fn canonical_slug(slug: Option<String>, cwd: Option<&Path>) -> Option<String> {
    let s = slug?;
    let aliases = crate::backlog::pr_link::aliases_with_probe(cwd, None, std::iter::empty());
    Some(crate::backlog::pr_link::canonical_repo_slug(&s, &aliases))
}

/// The missing-doc text: the touched files, the two accepted body forms,
/// and the two skills that write and check the doc. Create prints it as a
/// notice and proceeds; the merge doors print it as a warning.
pub fn missing_doc_text(files: &[String]) -> String {
    let mut out = format!(
        "{} changed file(s) are a user surface and the PR body names no doc",
        files.len()
    );
    for f in files.iter().take(5) {
        out.push_str(&format!("\n  {f}"));
    }
    if files.len() > 5 {
        out.push_str(&format!("\n  (and {} more)", files.len() - 5));
    }
    out.push_str("\n  add a `Docs:` line naming the doc PR or file, or `Docs: none, <reason>`");
    out.push_str("\n  write the doc with the fno-doc-writing skill; check it with asd-ste100");
    out
}

/// The merge-side blocker over facts already read. `files` is `None` when
/// the changed-file list was unreadable: with no `Docs:` line the gate
/// cannot answer (unknown, never a verdict); a satisfied `Docs:` line is
/// proof the obligation was met whatever the files were.
pub fn docs_blocker(files: Option<&[String]>, body: &str, cwd: &Path, pr: u64) -> Option<Blocker> {
    docs_blocker_with(files, &[], body, cwd, pr)
}

/// `docs_blocker` plus the files whose patch declares a CLI surface.
pub fn docs_blocker_with(
    files: Option<&[String]>,
    content_hits: &[String],
    body: &str,
    cwd: &Path,
    pr: u64,
) -> Option<Blocker> {
    let patterns = user_surface_paths(cwd);
    if patterns.is_empty() {
        return None;
    }
    if body_names_doc(body) {
        return None;
    }
    let Some(files) = files else {
        return Some(Blocker {
            code: "docs_surface_unknown".to_string(),
            class: BlockerClass::Unknown,
            detail: format!(
                "PR {pr}: the changed-file list was unreadable, so the docs gate cannot answer"
            ),
        });
    };
    let mut touched = surface_files(files, cwd);
    touched.extend(
        content_hits
            .iter()
            .filter(|f| !touched.contains(f))
            .cloned()
            .collect::<Vec<_>>(),
    );
    if touched.is_empty() {
        return None;
    }
    // A changed doc file is its own Docs line. The obligation is the
    // PR's, and a diff that carries the doc itself has met it; a diff
    // with no doc file still holds.
    if touched.iter().any(|f| is_doc_file(f)) {
        return None;
    }
    Some(Blocker {
        code: "docs_line_missing".to_string(),
        class: BlockerClass::Held,
        detail: format!(
            "PR {pr} changed user-surface files with no `Docs:` line in the body: {}",
            missing_doc_text(&touched)
        ),
    })
}

/// The extensions `value_points_at_doc` accepts as a doc token, shared
/// with the changed-doc-file escape in `docs_blocker` and the visual
/// gate's doc-file exemption.
pub(crate) fn is_doc_file(path: &str) -> bool {
    path.ends_with(".md") || path.ends_with(".mdx")
}

/// The merge-side gate: the PR's own body plus its changed files, read
/// through the caller's probes. Disarmed projects spend no GitHub call.
pub fn docs_gate_blocker<P: GateReads>(probes: &P, cwd: &Path, facts: &PrFacts) -> Option<Blocker> {
    if user_surface_paths(cwd).is_empty() {
        return None;
    }
    let body = facts.body.as_deref().unwrap_or("");
    let files = crate::merge_gates::pr_file_paths(probes, cwd, facts.number);
    let hits = if body_names_doc(body) || !builtin_armed(cwd) {
        Vec::new()
    } else {
        crate::merge_gates::pr_cli_surface_files(probes, cwd, facts.number)
    };
    docs_blocker_with(files.as_deref(), &hits, body, cwd, facts.number)
}

#[cfg(test)]
#[path = "docs_gate_tests.rs"]
mod tests;
