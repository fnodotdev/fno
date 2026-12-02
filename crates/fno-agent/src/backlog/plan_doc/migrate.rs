//! Synonym frontmatter-key collapse, byte-preserving, the port of
//! `cli/src/fno/plan/migrate_keys.py`. Line-level rename over a plans dir:
//! one canonical key per axis, no YAML round-trip, body byte-intact.

use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

use super::codec::atomic_write;

/// Legacy synonym -> canonical key. `deliverable_type` is intentionally absent
/// (a different axis with live readers, not a synonym of `type`).
pub const RENAME: &[(&str, &str)] = &[
    ("graph_node_id", "node"),
    ("created_at", "created"),
    ("depends_on", "blocked_by"),
    ("kind", "type"),
];

fn front_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    // Non-greedy so the FIRST frontmatter block wins even if the body carries
    // a `---` rule.
    CELL.get_or_init(|| Regex::new(r"\A(---\n)(?s)(.*?)\n---(.*)\z").unwrap())
}

fn key_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"^([ \t]*)([A-Za-z0-9_]+)([ \t]*:)(.*)$").unwrap())
}

fn rename_target(key: &str) -> Option<&'static str> {
    RENAME.iter().find(|(k, _)| *k == key).map(|(_, t)| *t)
}

/// Strip surrounding whitespace, then one pair of matching quotes.
fn scalar(raw: &str) -> &str {
    let raw = raw.trim();
    if raw.len() >= 2 {
        let b = raw.as_bytes();
        if b[0] == b[raw.len() - 1] && (b[0] == b'\'' || b[0] == b'"') {
            return &raw[1..raw.len() - 1];
        }
    }
    raw
}

/// Top-level keys of a frontmatter block (indented lines are nested, not keys).
fn top_level_keys(fm: &str) -> std::collections::HashSet<String> {
    let mut keys = std::collections::HashSet::new();
    for line in fm.lines() {
        if let Some(c) = key_re().captures(line) {
            if c[1].is_empty() {
                keys.insert(c[2].to_string());
            }
        }
    }
    keys
}

/// Return (new_text, notes). new_text is None when nothing changed.
///
/// notes describe every rename / drop / kept-for-review decision, so the CLI
/// receipt is a faithful account of what the migration did to each file.
pub fn migrate_text(text: &str) -> (Option<String>, Vec<String>) {
    let m = match front_re().captures(text) {
        Some(m) => m,
        None => return (None, Vec::new()),
    };
    let fm = &m[2];
    let mut present = top_level_keys(fm);

    // Node identity resolves from `node` OR its legacy `graph_node_id` (they
    // collapse to the same key), so a file carrying graph_node_id + claims
    // drops the duplicate claims in the SAME pass as the rename: single-pass
    // idempotent.
    let mut node_val: Option<String> = None;
    for wanted in ["node", "graph_node_id"] {
        for line in fm.lines() {
            if let Some(c) = key_re().captures(line) {
                if c[1].is_empty() && &c[2] == wanted {
                    node_val = Some(scalar(&c[4]).to_string());
                    break;
                }
            }
        }
        if node_val.is_some() {
            break;
        }
    }

    let mut out: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut changed = false;
    for line in fm.lines() {
        let km = match key_re().captures(line) {
            Some(c) if c[1].is_empty() => c,
            // Indented or non-key lines pass through untouched.
            _ => {
                out.push(line.to_string());
                continue;
            }
        };
        let key = &km[2];
        let target = rename_target(key);
        if let Some(target) = target {
            if present.contains(target) {
                notes.push(format!("kept {key} ({target} also present) - review"));
                out.push(line.to_string());
            } else {
                out.push(format!("{}{}{}{}", &km[1], target, &km[3], &km[4]));
                present.remove(key);
                present.insert(target.to_string());
                changed = true;
                notes.push(format!("{key} -> {target}"));
            }
            continue;
        }
        if key == "claims" {
            let cval = scalar(&km[4]);
            if let Some(node) = &node_val {
                if cval == node {
                    changed = true;
                    notes.push("dropped claims (== node)".to_string());
                    continue; // drop the duplicate line
                }
                notes.push("kept claims (differs from node) - review".to_string());
            }
            out.push(line.to_string());
            continue;
        }
        out.push(line.to_string());
    }

    if !changed {
        return (None, notes);
    }
    let text = format!("---\n{}\n---{}", out.join("\n"), &m[3]);
    (Some(text), notes)
}

/// The scan result the sweep returns.
#[derive(Debug, Default)]
pub struct MigrateResult {
    pub migrated: usize,
    pub skipped: usize,
    /// Files with a kept legacy key needing a human decision.
    pub review: usize,
    /// (path, notes) per migrated file.
    pub changes: Vec<(String, Vec<String>)>,
    /// (path, review list) per file a human must reconcile.
    pub review_files: Vec<(String, Vec<String>)>,
    pub warnings: Vec<String>,
    /// The `--gate-records` walk: cuts lift instead of RENAME, recursive.
    pub gate_records_mode: bool,
}

impl MigrateResult {
    pub fn summary(&self) -> String {
        format!(
            "{} migrated, {} need review, {} skipped",
            self.migrated, self.review, self.skipped
        )
    }
}

/// Scan every `*.md` in *plans_dir*, collapse synonym keys byte-preservingly.
pub fn migrate(plans_dir: &Path, apply: bool) -> MigrateResult {
    let mut res = MigrateResult::default();
    let entries = match std::fs::read_dir(plans_dir) {
        Ok(e) => e,
        Err(_) => {
            res.warnings
                .push(format!("plans dir not found: {}", plans_dir.display()));
            return res;
        }
    };
    let mut paths: Vec<std::path::PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "md").unwrap_or(false))
        .collect();
    paths.sort();
    migrate_paths(&mut res, paths, apply);
    res
}

/// Apply one text migration over a sorted path list: the shared walk of both
/// migration modes.
fn migrate_paths(res: &mut MigrateResult, paths: Vec<std::path::PathBuf>, apply: bool) {
    for path in paths {
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                res.skipped += 1;
                res.warnings
                    .push(format!("skip (unreadable): {}: {e}", path.display()));
                continue;
            }
        };
        let (new_text, notes) = if res.gate_records_mode {
            gate_records_text(&text)
        } else {
            migrate_text(&text)
        };
        let review_notes: Vec<String> = notes
            .iter()
            .filter(|n| n.contains("review"))
            .cloned()
            .collect();
        let had_review = !review_notes.is_empty();
        if had_review {
            // Record the path so the receipt can name which files a human must
            // reconcile - a bare count is useless without the list.
            res.review += 1;
            res.review_files
                .push((path.display().to_string(), review_notes));
        }
        let new_text = match new_text {
            Some(t) => t,
            None => {
                res.skipped += 1;
                continue;
            }
        };
        res.migrated += 1;
        res.changes.push((path.display().to_string(), notes));
        if apply {
            // Atomic (tmp + rename): an interrupted migration never leaves a
            // plan half-written, so a re-run stays idempotent and recoverable.
            let _ = atomic_write(&path, &new_text);
        }
    }
}

/// The `--gate-records` migration: lift the record keys (`records::GATE_KEYS`)
/// out of frontmatter into the `## Gate records` fence, appending the section
/// when the body has none. Line-level and byte-preserving,
/// like `migrate_text`; the RENAME table never runs here.
pub fn gate_records(plans_dir: &Path, apply: bool) -> MigrateResult {
    let mut res = MigrateResult::default();
    res.gate_records_mode = true;
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    collect_md(plans_dir, &mut paths);
    paths.sort();
    if paths.is_empty() && !plans_dir.is_dir() {
        res.warnings
            .push(format!("plans dir not found: {}", plans_dir.display()));
    }
    migrate_paths(&mut res, paths, apply);
    res
}

/// Recursive `*.md` collect: block-bearing plans sit in subfolders too.
fn collect_md(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_md(&p, out);
        } else if p.extension().map(|x| x == "md").unwrap_or(false) {
            out.push(p);
        }
    }
}

/// The keys this mode lifts. Top-level only: nested keys stay.
const GATE_BLOCK_KEYS: &[&str] = super::records::GATE_KEYS;

/// Cut `key:` plus every following indented, blank or comment line, up to the
/// next top-level key. Returns the cut lines and the fm-index range end.
fn cut_block(fm_lines: &[&str], start: usize) -> (Vec<String>, usize) {
    let mut cut: Vec<String> = Vec::new();
    let mut i = start;
    while let Some(line) = fm_lines.get(i) {
        if i > start && migrate_key(line).is_some() {
            break;
        }
        cut.push((*line).to_string());
        i += 1;
    }
    (cut, i)
}

/// One YAML-safe plain or quoted scalar.
fn yaml_scalar(text: &str) -> String {
    serde_yaml_ng::to_string(text)
        .map(|t| t.trim_end().to_string())
        .unwrap_or_else(|_| format!("{text:?}"))
}

/// The top-level key of a frontmatter line, via migrate.rs's own key regex.
fn migrate_key(line: &str) -> Option<String> {
    key_re()
        .captures(line)
        .filter(|c| c[1].is_empty())
        .map(|c| c[2].to_string())
}

/// Parse back: the cut text must yield the same YAML values the frontmatter
/// carried, or the file needs a human. The error names why, for the note.
fn cut_round_trips(fm: &str, cut_text: &str) -> Result<(), RoundTrip> {
    let fm_value: serde_yaml_ng::Value = serde_yaml_ng::from_str(fm)
        .map_err(|e| RoundTrip(format!("frontmatter does not parse: {e}")))?;
    let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(cut_text)
        .map_err(|e| RoundTrip(format!("the cut does not parse: {e}")))?;
    let parsed_map = parsed
        .as_mapping()
        .ok_or_else(|| RoundTrip("the cut is not a YAML mapping".into()))?;
    for (k, v) in parsed_map {
        let key = k.as_str().unwrap_or_default();
        let original = fm_value
            .get(key)
            .cloned()
            .unwrap_or(serde_yaml_ng::Value::Null);
        if super::doc::yaml_to_json(v) != super::doc::yaml_to_json(&original) {
            return Err(RoundTrip(format!("{key} cut does not round-trip")));
        }
    }
    Ok(())
}

/// Why a cut failed its parse-back, worded for the review note.
struct RoundTrip(String);

impl std::fmt::Display for RoundTrip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Place the cut into the record fence (splicing into an existing one), keep
/// the newest url as a scalar `pr_url` for the Obsidian PR column, and prove
/// the migrated file lifts clean: no both-places, no stranger key.
fn place_cut(
    fm: &str,
    mut keep: Vec<String>,
    body: &str,
    has_section: bool,
    per_key: &[(&str, String)],
    cut_text: &str,
    notes: &mut Vec<String>,
) -> Option<String> {
    let new_body = if has_section {
        match super::records::set_blocks(body, per_key) {
            Ok(b) => b,
            Err(e) => {
                notes.push(format!("kept ({e}) - review"));
                return None;
            }
        }
    } else {
        format!(
            "{}\n## Gate records\n\n```yaml\n{}\n```\n",
            body.trim_end_matches('\n'),
            cut_text
        )
    };
    if !top_level_keys(fm).contains("pr_url") {
        let urls = super::records::body_list(&new_body, "urls").ok().flatten();
        if let Some(last) = urls.as_ref().and_then(|u| u.last()) {
            keep.push(format!("pr_url: {}", yaml_scalar(last)));
        }
    }
    let new_text = format!("---\n{}\n---{}", keep.join("\n"), new_body);
    match super::doc::load_plan_text(&new_text).map(|d| d.validation_map().map(|_| ())) {
        Ok(Ok(())) => Some(new_text),
        Ok(Err(e)) => {
            notes.push(format!(
                "kept (the migrated file does not lift: {e}) - review"
            ));
            None
        }
        Err(e) => {
            notes.push(format!(
                "kept (the migrated file does not parse: {e}) - review"
            ));
            None
        }
    }
}

/// One file's gate-records lift: (new_text, notes). new_text is None when
/// nothing changed; a review note names why the file stays untouched.
pub fn gate_records_text(text: &str) -> (Option<String>, Vec<String>) {
    let mut notes: Vec<String> = Vec::new();
    let m = match front_re().captures(text) {
        Some(m) => m,
        None => return (None, notes),
    };
    let fm = &m[2];
    let fm_lines: Vec<&str> = fm.lines().collect();

    // A body that already carries the section takes the cut inside its fence;
    // a key the fence already holds would make two copies, so a human decides.
    let body = &m[3];
    let existing = match super::records::body_records(body) {
        Ok(r) => r,
        Err(e) => {
            notes.push(format!("kept ({e}) - review"));
            return (None, notes);
        }
    };

    // Find the cut ranges: each gate key's block, in line order.
    let mut keep: Vec<String> = Vec::new();
    let mut cut: Vec<String> = Vec::new();
    let mut per_key: Vec<(&str, String)> = Vec::new();
    let mut blocks = 0usize;
    let mut i = 0usize;
    while let Some(line) = fm_lines.get(i) {
        match migrate_key(line) {
            Some(k) if GATE_BLOCK_KEYS.contains(&k.as_str()) => {
                if existing.as_ref().is_some_and(|r| r.contains_key(&k)) {
                    notes.push(format!(
                        "kept ({k} is in both frontmatter and ## Gate records) - review"
                    ));
                    return (None, notes);
                }
                let (mut part, next) = cut_block(&fm_lines, i);
                // A fence inside frontmatter would break the record fence.
                if part.iter().any(|l| l.trim_start().starts_with("```")) {
                    notes.push("kept (a gate block carries a ``` fence line) - review".to_string());
                    return (None, notes);
                }
                blocks += 1;
                let key = GATE_BLOCK_KEYS
                    .iter()
                    .find(|g| **g == k)
                    .copied()
                    .unwrap_or_default();
                per_key.push((key, part.join("\n")));
                cut.append(&mut part);
                i = next;
            }
            _ => {
                keep.push((*line).to_string());
                i += 1;
            }
        }
    }
    if blocks == 0 {
        return (None, notes);
    }

    let cut_text = cut.join("\n");
    if let Err(why) = cut_round_trips(fm, &cut_text) {
        notes.push(format!("kept ({why}) - review"));
        return (None, notes);
    }

    let Some(new_text) = place_cut(
        fm,
        keep,
        body,
        existing.is_some(),
        &per_key,
        &cut_text,
        &mut notes,
    ) else {
        return (None, notes);
    };
    for key in GATE_BLOCK_KEYS {
        if cut.iter().any(|l| migrate_key(l).as_deref() == Some(*key)) {
            notes.push(format!("{key} -> ## Gate records"));
        }
    }
    (Some(new_text), notes)
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
