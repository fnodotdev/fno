//! The launch-page renderer: one reference per harness under
//! `skills/agent/references/`, joined from a hand-written prose source and
//! the harness's own `--help`, captured verbatim. The flag tables are read
//! from the captured text, never typed, so a harness flag change reaches the
//! page through a recapture alone.

use std::path::Path;

const PROSE_DIR: &str = "docs/harnesses/launch";
const HELP_DIR: &str = "docs/harnesses/help";
const PAGE_DIR: &str = "skills/agent/references";

/// An entry at this indent or less opens a new row; anything deeper
/// continues the row above it. Commander, clap and opencode all indent their
/// entries 2 to 6 columns and their wrapped descriptions further.
const ENTRY_INDENT_MAX: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    Flags,
    Commands,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpSection {
    pub kind: SectionKind,
    pub title: String,
    pub entries: Vec<(String, String)>,
}

/// One captured `--help`: the snapshot's own header names the command and
/// the version it was captured from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub command: String,
    pub version: String,
    pub sections: Vec<HelpSection>,
}

/// A section header is an unindented line that ends in a colon (commander,
/// clap) or is all capitals (opencode). Every other unindented line, such as
/// `Usage: claude [options]`, closes the section and opens none. A colon
/// header naming no kind still holds flags (muse's `Safety (...):`): only
/// dash entries join it, and an empty section is dropped.
fn section_of(line: &str) -> Option<(SectionKind, String)> {
    let all_caps = line.chars().all(|c| c.is_ascii_uppercase() || c == ' ');
    if !line.ends_with(':') && !all_caps {
        return None;
    }
    let title = line.trim_end_matches(':').to_string();
    let lower = title.to_ascii_lowercase();
    if lower.contains("option") || lower.contains("flag") {
        Some((SectionKind::Flags, title))
    } else if lower.contains("command") {
        Some((SectionKind::Commands, title))
    } else if !all_caps {
        Some((SectionKind::Flags, title))
    } else {
        None
    }
}

fn is_entry(kind: SectionKind, body: &str) -> bool {
    let mut chars = body.chars();
    match kind {
        SectionKind::Flags => {
            chars.next() == Some('-')
                && matches!(chars.next(), Some(c) if c == '-' || c.is_ascii_alphanumeric())
        }
        SectionKind::Commands => matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric()),
    }
}

/// Parse the flag and command sections of one `--help` text.
pub fn parse_help(text: &str) -> Vec<HelpSection> {
    let mut sections = Vec::new();
    let mut cur: Option<HelpSection> = None;
    let mut entry_indent: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        let body = line.trim_start();
        if body.is_empty() {
            continue;
        }
        let indent = line.len() - body.len();
        if indent == 0 {
            sections.extend(cur.take().filter(|s| !s.entries.is_empty()));
            entry_indent = None;
            cur = section_of(body).map(|(kind, title)| HelpSection {
                kind,
                title,
                entries: Vec::new(),
            });
            continue;
        }
        let Some(sec) = cur.as_mut() else { continue };
        if indent <= ENTRY_INDENT_MAX && is_entry(sec.kind, body) {
            let (spec, desc) = match body.find("  ") {
                Some(i) => (body[..i].to_string(), body[i..].trim().to_string()),
                None => (body.to_string(), String::new()),
            };
            sec.entries.push((spec, desc));
            entry_indent = Some(indent);
        } else if entry_indent.is_some_and(|ei| indent > ei) {
            if let Some((_, desc)) = sec.entries.last_mut() {
                if !desc.is_empty() {
                    desc.push(' ');
                }
                desc.push_str(body);
            }
        } else {
            entry_indent = None;
        }
    }
    sections.extend(cur.filter(|s| !s.entries.is_empty()));
    sections
}

/// Read one snapshot file: `$ <command> --help`, `version: <v>`, a blank
/// line, then the help verbatim.
pub fn parse_snapshot(name: &str, text: &str) -> Result<Snapshot, String> {
    let mut lines = text.splitn(3, '\n');
    let command = lines
        .next()
        .and_then(|l| l.strip_prefix("$ "))
        .and_then(|l| l.trim_end().strip_suffix(" --help"))
        .ok_or_else(|| format!("{HELP_DIR}/{name}: line 1 must read `$ <command> --help`"))?
        .to_string();
    let version = lines
        .next()
        .and_then(|l| l.strip_prefix("version: "))
        .ok_or_else(|| format!("{HELP_DIR}/{name}: line 2 must read `version: <v>`"))?
        .trim_end()
        .to_string();
    Ok(Snapshot {
        command,
        version,
        sections: parse_help(lines.next().unwrap_or("")),
    })
}

/// One table cell: one line, no dashes the house style bars, no bare pipe.
fn cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['\u{2014}', '\u{2013}'], "-")
        .replace('|', "\\|")
}

fn render_page(harness: &str, prose: &str, snaps: &[Snapshot]) -> String {
    let mut out = format!(
        "<!-- GENERATED by `fno doctor harness-matrix --write`. DO NOT EDIT. \
         Edit {PROSE_DIR}/launch-{harness}.md, or recapture {HELP_DIR}/. -->\n"
    );
    out.push_str(prose.trim_end());
    out.push_str("\n\n## Flags from --help\n\n");
    if snaps.is_empty() {
        out.push_str(&format!(
            "No `{harness} --help` is captured yet. The harness-launch-docs workflow captures it once the binary installs.\n"
        ));
        return out;
    }
    out.push_str(
        "These tables are read from the harness's own `--help`. The harness-launch-docs workflow recaptures it every week.\n",
    );
    for snap in snaps {
        out.push_str(&format!(
            "\n### `{} --help`\n\nCaptured from `{}`.\n",
            snap.command, snap.version
        ));
        // A help layout the parser does not know reads as an empty capture,
        // never as a harness with no flags.
        if snap.sections.is_empty() {
            out.push_str("\nNo flag or command section was read from this capture.\n");
        }
        for sec in &snap.sections {
            let head = match sec.kind {
                SectionKind::Flags => "Flag",
                SectionKind::Commands => "Command",
            };
            out.push_str(&format!(
                "\n#### {}\n\n| {head} | What it does |\n|---|---|\n",
                sec.title
            ));
            for (spec, desc) in &sec.entries {
                out.push_str(&format!("| `{}` | {} |\n", cell(spec), cell(desc)));
            }
        }
    }
    out
}

/// A missing directory reads as empty: a checkout or fixture root with no
/// launch sources renders no pages rather than failing the matrix door.
fn sorted_names(dir: &Path, ext: &str) -> Result<Vec<String>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let read = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut names: Vec<String> = read
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(ext))
        .collect();
    names.sort();
    Ok(names)
}

/// Every launch page as `(repo-relative path, text)`: one per prose source,
/// joined with the snapshots whose command starts with that harness.
pub fn render_pages(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut snaps = Vec::new();
    for name in sorted_names(&root.join(HELP_DIR), ".txt")? {
        let text = std::fs::read_to_string(root.join(HELP_DIR).join(&name))
            .map_err(|e| format!("cannot read {HELP_DIR}/{name}: {e}"))?;
        snaps.push(parse_snapshot(&name, &text)?);
    }
    let mut pages = Vec::new();
    for name in sorted_names(&root.join(PROSE_DIR), ".md")? {
        // Sources share the page's `launch-` basename: a bare `claude.md`
        // reads as a CLAUDE.md memory file on a case-insensitive disk.
        let Some(harness) = name
            .strip_prefix("launch-")
            .and_then(|n| n.strip_suffix(".md"))
        else {
            continue;
        };
        let prose = std::fs::read_to_string(root.join(PROSE_DIR).join(&name))
            .map_err(|e| format!("cannot read {PROSE_DIR}/{name}: {e}"))?;
        let own: Vec<Snapshot> = snaps
            .iter()
            .filter(|s| s.command.split_whitespace().next() == Some(harness))
            .cloned()
            .collect();
        pages.push((
            format!("{PAGE_DIR}/{name}"),
            render_page(harness, &prose, &own),
        ));
    }
    Ok(pages)
}

#[cfg(test)]
#[path = "launch_flags_tests.rs"]
mod tests;
