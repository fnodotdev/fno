//! fold of `hooks/plan-location-guard.sh` into `gate.rs`'s chain, for
//! Claude's Write PreToolUse. Same decision, same block wording as the bash
//! guard; the plans-dir resolution runs in-process via
//! `crate::backlog::plans_dirs::plans_dirs` instead of shelling to
//! `fno do plan path` and `fno-agent state plans-dirs`, and the
//! `guard_decision` row commits through `gate.rs`'s batch pass instead of a
//! separate `fno doctor event emit-envelope` fork. Codex still runs
//! the bash script directly (`hooks/codex-hooks.json`); this leg never
//! replaces it there, and the bash script and its test suite stay as
//! Codex's own implementation.

use super::worktree_write_protect::{absolute, physical_path};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Payload {
    tool_name: Option<String>,
    cwd: Option<String>,
    tool_input: ToolInput,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ToolInput {
    file_path: Option<String>,
    content: Option<String>,
    command: Option<String>,
}

const TEST_PATH_MARKERS: &[&str] = &["/test/", "/tests/", "/fixtures/", "/testdata/"];

pub fn run(_args: &[String]) -> i32 {
    let raw = super::read_stdin();
    // Pre-filter: nothing here can fire without a `.md` target somewhere in
    // the payload. Skip the parse for every other write.
    if !raw.contains(".md") {
        return super::emit_allow();
    }
    let payload: Payload = serde_json::from_str(raw.trim()).unwrap_or_default();
    let tool = payload.tool_name.unwrap_or_default();
    let file_path = payload.tool_input.file_path.unwrap_or_default();
    // Port of bash's `[[ -n "$CWD" && -d "$CWD" ]] || CWD="$(pwd)"`: an
    // empty OR non-folder payload cwd falls back to the hook process's own
    // cwd, not to the bogus string itself.
    let cwd = payload
        .cwd
        .filter(|c| !c.is_empty() && Path::new(c).is_dir())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        });

    let mut targets: Vec<String> = Vec::new();
    if tool == "Write" && !file_path.is_empty() {
        targets.push(file_path.clone());
    }
    if let Some(command) = payload.tool_input.command.as_deref() {
        for line in command.lines() {
            if let Some(rest) = line.strip_prefix("*** Add File: ") {
                let p = rest.trim_end_matches('\r');
                if !p.is_empty() {
                    targets.push(p.to_string());
                }
            }
        }
    }
    if targets.is_empty() {
        return finish(&cwd, &tool, None);
    }

    let plans_dirs = accepted_plans_dirs(&cwd);
    if plans_dirs.is_empty() {
        return finish(&cwd, &tool, None);
    }

    let content = payload.tool_input.content.unwrap_or_default();
    for t in &targets {
        if !t.ends_with(".md") {
            continue;
        }
        if is_test_path(t) {
            continue;
        }
        let abs = absolute(t, &cwd);
        if let Some(phys) = physical_path(&abs) {
            if plans_dirs.iter().any(|d| under(&phys, d)) {
                continue;
            }
        }

        let mut reason: Option<String> = None;
        if t.contains("/plans/") {
            reason = Some(format!(
                "plan-location: `{t}` is a plans path outside every known plans dir."
            ));
        }
        if reason.is_none() && tool == "Write" && t == &file_path && has_plan_frontmatter(&content)
        {
            reason = Some(format!(
                "plan-location: `{t}` has plan frontmatter (node/slug) but is outside every known plans dir."
            ));
        }
        let Some(reason) = reason else {
            continue;
        };
        return finish(&cwd, &tool, Some(full_reason(&reason)));
    }
    finish(&cwd, &tool, None)
}

/// Every accepted plans dir for `cwd`: the SESSION's own plans dir first
/// (`crate::backlog::plans_path::plans_content_dir`, the in-process form of
/// `fno do plan path`'s dirname - the bash `fno_plans_dir` half of
/// `fno_plans_dirs_all`), then one per REGISTERED project
/// (`crate::backlog::plans_dirs::plans_dirs`, the bash `fno-agent state
/// plans-dirs` half). Mirrors `fno_plans_dirs_all`'s own short-circuit: when
/// the session's own plans dir cannot be resolved, bash's `fno_plans_dir ||
/// return 1` drops the WHOLE list (the registered-project half included),
/// and the guard then fails open on every target - the convention cannot be
/// stated at all, not just half of it. Deduplicated; physical throughout,
/// like the bash resolver's own contract.
fn accepted_plans_dirs(cwd: &str) -> Vec<PathBuf> {
    let anchor = Path::new(cwd);
    let Some(session_dir) =
        crate::backlog::plans_path::plans_content_dir(anchor).and_then(|d| physical_path(&d))
    else {
        return Vec::new();
    };
    let mut dirs = vec![session_dir];
    dirs.extend(
        crate::backlog::plans_dirs::plans_dirs(anchor)
            .into_iter()
            .filter_map(|d| physical_path(&d)),
    );
    dirs.sort();
    dirs.dedup();
    dirs
}

fn full_reason(reason: &str) -> String {
    format!(
        "{reason} Resolve the save path from the node's project root (`fno backlog get <node>` \
         prints it as `cwd`), not this session's, then write there: `cd <project-root> && \
         fno do plan path --slug \"<slug>\" [--node \"<node-id>\"]`. Change a project's \
         destination with `fno config` (plans_dir) or the plansDirectory setting, not by \
         writing elsewhere."
    )
}

fn finish(cwd: &str, tool: &str, reason: Option<String>) -> i32 {
    super::emit_guard_decision(
        Path::new(cwd),
        "plan-location-guard",
        tool,
        reason.is_some(),
    );
    match reason {
        Some(r) => super::emit_block(&r),
        None => super::emit_allow(),
    }
}

/// Port of `_is_test_path`: scaffolding that legitimately holds plan-shaped
/// docs outside the plans dir.
fn is_test_path(t: &str) -> bool {
    TEST_PATH_MARKERS.iter().any(|m| t.contains(m))
}

/// Port of `fno_under_plans_dir`'s containment half (the resolve already
/// happened in `physical_path`): a self-or-descendant test, not a lexical
/// prefix, so a sibling that merely shares the string (`plans-archive`)
/// never matches.
fn under(phys: &Path, plans_dir: &Path) -> bool {
    format!("{}/", phys.display()).starts_with(&format!("{}/", plans_dir.display()))
}

/// Port of `_has_plan_frontmatter`: only the LEADING `---` block is read, and
/// it must carry a line starting `node:`, a line starting `slug:`, and
/// (anywhere in the block) `type:` or `status:`.
fn has_plan_frontmatter(content: &str) -> bool {
    if content.is_empty() {
        return false;
    }
    let mut lines = content.lines();
    match lines.next() {
        Some(l) if l.trim_end_matches('\r') == "---" => {}
        _ => return false,
    }
    let mut fm = String::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line == "---" || line == "..." {
            break;
        }
        fm.push_str(line);
        fm.push('\n');
    }
    let has_node = fm.lines().any(|l| l.starts_with("node:"));
    let has_slug = fm.lines().any(|l| l.starts_with("slug:"));
    has_node && has_slug && (fm.contains("type:") || fm.contains("status:"))
}

#[cfg(test)]
#[path = "plan_location_guard_tests.rs"]
mod tests;
