//! Proof that a review round's diff reached the reviewer's context.
//!
//! The harness transcript holds the text each tool call returned to the
//! model, after the harness's own cuts. A file of the round's scope counts as
//! read when every line of every hunk body is covered by runs found in those
//! tool results. A run is a stretch of consecutive hunk lines that appears in
//! order inside one tool result. It counts when it is at least [`FLOOR`] lines
//! long, is the whole hunk, or reaches the hunk's first or last line, so a few
//! scattered search hits never add up to a read.
//!
//! Only text a tool returned counts. What the session itself typed (a Write
//! or Edit input, a command line) is never a read. A context or added line
//! also matches without its diff marker, so a read of the changed file covers
//! it. A removed line matches only with its `-` marker. Lines compare on their
//! first [`LINE_CAP`] characters.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The shortest run that counts anywhere inside a hunk.
pub(crate) const FLOOR: usize = 8;
/// Lines compare on this many leading characters.
pub(crate) const LINE_CAP: usize = 2000;

/// Why the read could not be checked. Every variant refuses the record.
#[derive(Debug)]
pub(crate) enum Unproven {
    /// The harness keeps no tool-result record that fno can read.
    NoReader(String),
    /// No transcript for the session was found.
    NoTranscript(String),
    /// The harness's session store could not be walked.
    Store(&'static str),
    /// A transcript file could not be read.
    Read {
        path: PathBuf,
        error: std::io::Error,
    },
    /// The read ran past its time budget.
    OutOfTime(u64),
}

impl std::fmt::Display for Unproven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoReader(harness) => write!(f, "fno cannot read the tool results of a {harness} session, so the read cannot be proven there"),
            Self::NoTranscript(session) => write!(f, "no transcript of session {session} was found"),
            Self::Store(why) => f.write_str(why),
            Self::Read { path, error } => write!(f, "the transcript {} could not be read: {error}", path.display()),
            Self::OutOfTime(secs) => write!(f, "the transcript read ran past its {secs} s budget"),
        }
    }
}

/// One file of the diff: its path and the lines of each hunk body as they
/// compare (context and added lines without their marker, removed lines with
/// it).
pub(crate) struct Section {
    pub path: String,
    pub start: usize,
    pub end: usize,
    hunks: Vec<Vec<String>>,
}

fn cap(line: &str) -> String {
    line.trim_end().chars().take(LINE_CAP).collect()
}

/// The diff split into files. `files` names the paths the scope changes; a
/// section takes the one its `diff --git` header ends with. `start..end` is
/// the section's byte range in `diff`.
pub(crate) fn sections(diff: &str, files: &[String]) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut offset = 0;
    for raw in diff.split_inclusive('\n') {
        let line = raw.trim_end_matches('\n');
        if let Some(header) = line.strip_prefix("diff --git ") {
            if let Some(last) = out.last_mut() {
                last.end = offset;
            }
            let path = files
                .iter()
                .find(|f| header.ends_with(&format!(" b/{f}")))
                .cloned()
                .unwrap_or_else(|| header.rsplit(" b/").next().unwrap_or(header).to_string());
            out.push(Section {
                path,
                start: offset,
                end: diff.len(),
                hunks: Vec::new(),
            });
        } else if let Some(section) = out.last_mut() {
            if line.starts_with("@@") {
                section.hunks.push(Vec::new());
            } else if let Some(hunk) = section.hunks.last_mut() {
                if let Some(body) = line.strip_prefix([' ', '+']) {
                    hunk.push(cap(body));
                } else if line.starts_with('-') {
                    hunk.push(cap(line));
                }
            }
        }
        offset += raw.len();
    }
    out
}

/// A tool result's lines as they compare: the Read tool's line-number prefix
/// removed, then capped. The second view also drops a leading diff marker,
/// so a diff read covers context and added lines while a removal keeps `-`.
fn views(text: &str) -> [Vec<String>; 2] {
    let lines: Vec<&str> = text.lines().map(strip_number).collect();
    let plain = lines.iter().map(|l| cap(l)).collect();
    let unmarked = lines
        .iter()
        .map(|l| cap(l.strip_prefix([' ', '+']).unwrap_or(l)))
        .collect();
    [plain, unmarked]
}

/// `   12\t` or `12→` at the start of a Read result line.
fn strip_number(line: &str) -> &str {
    let rest = line.trim_start();
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if after.len() == rest.len() {
        return line;
    }
    after
        .strip_prefix('\t')
        .or_else(|| after.strip_prefix('→'))
        .unwrap_or(line)
}

/// Where each line sits in one view of one result.
fn index(view: &[String]) -> HashMap<&str, Vec<usize>> {
    let mut at: HashMap<&str, Vec<usize>> = HashMap::new();
    for (p, line) in view.iter().enumerate() {
        at.entry(line.as_str()).or_default().push(p);
    }
    at
}

/// Mark the hunk lines covered by runs inside one view of one result.
fn cover(hunk: &[String], covered: &mut [bool], at: &HashMap<&str, Vec<usize>>) {
    let n = hunk.len();
    let mut close = |end: usize, len: usize| {
        let start = end + 1 - len;
        if len >= FLOOR || len == n || start == 0 || end == n - 1 {
            covered
                .iter_mut()
                .take(end + 1)
                .skip(start)
                .for_each(|c| *c = true);
        }
    };
    let mut prev: HashMap<usize, usize> = HashMap::new();
    for (i, line) in hunk.iter().enumerate() {
        let mut cur: HashMap<usize, usize> = HashMap::new();
        for &p in at.get(line.as_str()).into_iter().flatten() {
            let len = p
                .checked_sub(1)
                .and_then(|q| prev.get(&q))
                .copied()
                .unwrap_or(0)
                + 1;
            cur.insert(p, len);
        }
        for (&p, &len) in &prev {
            if !cur.contains_key(&(p + 1)) {
                close(i - 1, len);
            }
        }
        prev = cur;
    }
    for len in prev.into_values() {
        close(n - 1, len);
    }
}

/// Coverage of every hunk of every section, fed one tool result at a time.
struct Coverage<'a> {
    sections: &'a [Section],
    covered: Vec<Vec<Vec<bool>>>,
}

impl<'a> Coverage<'a> {
    fn new(sections: &'a [Section]) -> Self {
        let covered = sections
            .iter()
            .map(|s| s.hunks.iter().map(|h| vec![false; h.len()]).collect())
            .collect();
        Self { sections, covered }
    }

    fn add(&mut self, text: &str) {
        let [plain, unmarked] = views(text);
        let indexes = [index(&plain), index(&unmarked)];
        for (section, marks) in self.sections.iter().zip(&mut self.covered) {
            for (hunk, covered) in section.hunks.iter().zip(marks.iter_mut()) {
                if covered.iter().all(|c| *c) {
                    continue;
                }
                for at in &indexes {
                    cover(hunk, covered, at);
                }
            }
        }
    }

    fn done(&self) -> bool {
        self.covered.iter().flatten().flatten().all(|c| *c)
    }

    fn unread(&self) -> Vec<String> {
        self.sections
            .iter()
            .zip(&self.covered)
            .filter(|(_, marks)| !marks.iter().flatten().all(|c| *c))
            .map(|(s, _)| s.path.clone())
            .collect()
    }
}

/// Whether a review record's own read was proven: it carries a nonempty
/// `read_files`. Only such a record lets a later round start at its head.
pub(crate) fn proven_record(read_files: Option<&Value>) -> bool {
    matches!(read_files, Some(Value::Array(files)) if !files.is_empty())
}

/// One transcript line: a claude `user` message that carries tool results,
/// or a codex `response_item` whose payload is a tool's output.
#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    message: Option<Message>,
    #[serde(default)]
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: Value,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    content: Value,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    output: Value,
}

/// Every text leaf of a tool result. A string that holds JSON (codex wraps
/// some outputs that way) is opened too.
fn leaves(value: Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let trimmed = text.trim_start();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                if let Ok(inner) = serde_json::from_str::<Value>(trimmed) {
                    return leaves(inner, out);
                }
            }
            out.push(text);
        }
        Value::Array(items) => items.into_iter().for_each(|v| leaves(v, out)),
        Value::Object(map) => {
            for (key, v) in map {
                let text_key = matches!(
                    key.as_str(),
                    "text" | "output" | "content" | "stdout" | "stderr"
                );
                if text_key || v.is_array() || v.is_object() {
                    leaves(v, out);
                }
            }
        }
        _ => {}
    }
}

/// The tool-result texts one transcript line carries. Inputs are skipped.
fn results(line: Line) -> Vec<String> {
    let mut out = Vec::new();
    match (line.kind.as_str(), line.message, line.payload) {
        (
            "user",
            Some(Message {
                content: Value::Array(items),
            }),
            _,
        ) => {
            let blocks = items
                .into_iter()
                .filter_map(|item| serde_json::from_value::<Block>(item).ok());
            for block in blocks.filter(|b| b.kind == "tool_result") {
                let mut texts = Vec::new();
                leaves(block.content, &mut texts);
                out.push(texts.join("\n"));
            }
        }
        ("response_item", _, Some(payload)) if payload.kind.ends_with("_output") => {
            let mut texts = Vec::new();
            leaves(payload.output, &mut texts);
            out.push(texts.join("\n"));
        }
        _ => {}
    }
    out
}

/// The files of `sections` whose hunks the tool results in `transcripts`
/// do not cover. Each transcript is read line by line; a line with no tool
/// result is skipped before any parse, and the read stops once every hunk is
/// covered. A file that cannot be read, or a read past `deadline`, is an
/// error: it never passes.
pub(crate) fn unread(
    sections: &[Section],
    transcripts: &[PathBuf],
    deadline: Instant,
    budget_secs: u64,
) -> Result<Vec<String>, Unproven> {
    let mut coverage = Coverage::new(sections);
    for path in transcripts {
        if coverage.done() {
            break;
        }
        read_one(path, &mut coverage, deadline, budget_secs)?;
    }
    Ok(coverage.unread())
}

fn read_one(
    path: &Path,
    coverage: &mut Coverage<'_>,
    deadline: Instant,
    budget_secs: u64,
) -> Result<(), Unproven> {
    let failed = |error| Unproven::Read {
        path: path.to_path_buf(),
        error,
    };
    let file = std::fs::File::open(path).map_err(failed)?;
    let mut reader = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    loop {
        if Instant::now() > deadline {
            return Err(Unproven::OutOfTime(budget_secs));
        }
        buf.clear();
        if reader.read_until(b'\n', &mut buf).map_err(failed)? == 0 {
            return Ok(());
        }
        let has_result = contains(&buf, b"\"tool_result\"") || contains(&buf, b"_output\"");
        if !has_result {
            continue;
        }
        // A line cut mid-write, or any line that is not this shape, holds no
        // result this proof can use; skipping it can only refuse, never pass.
        let Ok(line) = serde_json::from_slice::<Line>(&buf) else {
            continue;
        };
        for text in results(line) {
            coverage.add(&text);
        }
        if coverage.done() {
            return Ok(());
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn numbered(lines: &[String], from: usize) -> String {
        lines
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{:>6}\t{l}", from + i))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn result(text: &str) -> String {
        json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": [{"type": "text", "text": text}]}]}}).to_string()
    }

    fn typed(text: &str) -> String {
        json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Write", "input": {"content": text}}]}}).to_string()
    }

    fn codex(text: &str) -> String {
        json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "output": [{"type": "input_text", "text": text}]}}).to_string()
    }

    #[test]
    fn read_shapes_prove_or_refuse() {
        let a: Vec<String> = (0..30).map(|i| format!("fn a{i}() {{}}")).collect();
        let b: Vec<String> = (0..12).map(|i| format!("let b{i} = {i};")).collect();
        let long = "x".repeat(3000);
        let mut diff = String::from("diff --git a/a.rs b/a.rs\nnew file mode 100644\n--- /dev/null\n+++ b/a.rs\n@@ -0,0 +1,30 @@\n");
        a.iter().for_each(|l| diff.push_str(&format!("+{l}\n")));
        diff.push_str("diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1,13 +1,13 @@\n");
        b.iter()
            .take(6)
            .for_each(|l| diff.push_str(&format!(" {l}\n")));
        diff.push_str("-let gone = 0;\n");
        diff.push_str(&format!("+{long}\n"));
        b.iter()
            .skip(6)
            .for_each(|l| diff.push_str(&format!(" {l}\n")));
        let files = ["a.rs".to_string(), "b.rs".to_string()];
        let both: &[&str] = &["a.rs", "b.rs"];
        let split = diff.find("diff --git a/b").unwrap();
        let (a_part, b_part) = diff.split_at(split);
        let lines: Vec<String> = diff.lines().map(str::to_string).collect();
        let windows = lines.split_at(25);
        let head = lines
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let grep: String = a.iter().step_by(3).cloned().collect::<Vec<_>>().join("\n");
        let mut b_file: Vec<String> = b.iter().take(6).cloned().collect();
        b_file.push(long.clone());
        b_file.extend(b.iter().skip(6).cloned());
        let b_cut: String = b_part
            .lines()
            .map(|l| l.chars().take(LINE_CAP + 1).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let cut = format!(
            "{}\n... 9000 bytes omitted ...\n",
            diff.get(..diff.len() / 2).unwrap()
        );
        let rows: Vec<(&str, Vec<String>, &[&str])> = vec![
            ("whole read", vec![result(&diff)], &[]),
            (
                "windows",
                vec![
                    result(&numbered(windows.0, 1)),
                    result(&numbered(windows.1, 26)),
                ],
                &[],
            ),
            ("per file", vec![result(a_part), result(b_part)], &[]),
            ("codex whole", vec![codex(&diff)], &[]),
            (
                "long line by prefix",
                vec![result(a_part), result(&b_cut)],
                &[],
            ),
            ("head", vec![result(&head)], both),
            ("wc", vec![result("51")], both),
            ("grep", vec![result(&grep)], both),
            ("dev null", vec![result("")], both),
            ("cut marker", vec![result(&cut)], &["b.rs"]),
            ("typed only", vec![typed(&diff)], both),
            (
                "removal seen only in a file read",
                vec![result(a_part), result(&numbered(&b_file, 1))],
                &["b.rs"],
            ),
        ];
        let dir = std::env::temp_dir().join(format!("read-proof-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sections = sections(&diff, &files);
        let later = Instant::now() + Duration::from_secs(60);
        for (name, lines, want) in rows {
            let path = dir.join(format!("{}.jsonl", name.replace(' ', "-")));
            std::fs::write(&path, lines.join("\n") + "\n").unwrap();
            let got = unread(&sections, &[path], later, 60).unwrap();
            assert_eq!(got, want.to_vec(), "{name}");
        }
        let proven = json!([{"path": "a.rs", "proof": "transcript"}]);
        assert!(proven_record(Some(&proven)), "prior record with read_files");
        assert!(!proven_record(None), "prior record without read_files");
        let missing = unread(&sections, &[dir.join("absent.jsonl")], later, 60);
        assert!(
            matches!(missing, Err(Unproven::Read { .. })),
            "unreadable transcript"
        );
        let path = dir.join("whole-read.jsonl");
        let late = unread(
            &sections,
            &[path],
            Instant::now() - Duration::from_secs(1),
            60,
        );
        assert!(matches!(late, Err(Unproven::OutOfTime(60))), "out of time");
        std::fs::remove_dir_all(&dir).ok();
    }
}
