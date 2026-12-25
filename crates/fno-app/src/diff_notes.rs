//! The comments a reviewer writes on diff lines, and the file that keeps
//! them. A comment carries a copy of its lines, so a new read of the diff
//! can find where they went and a comment never points at the wrong code.
//!
//! The store outlives the diff view: opening another diff, a host switch
//! and a restart all leave it alone. Only a confirmed send or the user
//! takes a comment out.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::right_pane::{DiffLine, FileDiff};
use fno::proto::chat_event::SessionKey;

/// Bump when the file's shape changes; another version is set aside.
const VERSION: u32 = 1;

/// Which diff a comment belongs to: one session's, read in one directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffId {
    pub key: SessionKey,
    pub cwd: String,
}

/// Where a comment is in its life. One value, so a comment can never be a
/// draft and sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteState {
    /// Left unfinished: it stays out of a send until the user adds it.
    Draft,
    /// Waits for the next send.
    Queued,
    /// The worker confirmed it.
    Sent { to: String },
}

/// One comment: the file, the lines as the user saw them, the words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub text: String,
    pub state: NoteState,
}

/// A run of lines inside one hunk, by index, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub file: usize,
    pub hunk: usize,
    pub from: usize,
    pub to: usize,
}

/// Where a comment's lines are in the diff now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    At(Spot),
    /// The file is in the diff, but no run in it reads the same.
    Changed(usize),
    /// The file left the diff.
    Gone,
}

/// The first and last of a side's numbers.
type Range = Option<(u64, u64)>;

fn ends(numbers: impl Iterator<Item = u64>) -> Range {
    numbers.fold(None, |ends, n| match ends {
        None => Some((n, n)),
        Some((first, _)) => Some((first, n)),
    })
}

/// The new-file numbers the lines cover.
fn new_range(lines: &[DiffLine]) -> Range {
    ends(lines.iter().filter_map(DiffLine::new_no))
}

/// The old-file numbers of the removed lines alone: a context line is
/// already named by its new number.
fn removed_range(lines: &[DiffLine]) -> Range {
    let removed = |l: &DiffLine| l.new_no().is_none().then(|| l.old_no()).flatten();
    ends(lines.iter().filter_map(removed))
}

/// The number a line sorts and measures distance by.
fn line_no(line: &DiffLine) -> u64 {
    line.new_no().or(line.old_no()).unwrap_or(0)
}

/// How the card names a range: "Lines 15 to 17", "Line 9 and 1 removed".
pub fn range_label(lines: &[DiffLine]) -> String {
    let words = |(from, to): (u64, u64)| {
        if from == to {
            format!("ine {from}")
        } else {
            format!("ines {from} to {to}")
        }
    };
    let gone = lines.iter().filter(|l| l.sign() == '-').count();
    match (new_range(lines), removed_range(lines)) {
        (Some(new), Some(_)) => format!("L{} and {gone} removed", words(new)),
        (Some(new), None) => format!("L{}", words(new)),
        (None, Some(old)) => format!("Removed l{}", words(old)),
        (None, None) => String::new(),
    }
}

impl Note {
    /// Find the comment's lines in `files`: the run that reads the same,
    /// nearest to where the lines were.
    pub fn place(&self, files: &[FileDiff]) -> Place {
        let Some(file) = files.iter().position(|f| f.path == self.path) else {
            return Place::Gone;
        };
        place_lines(&self.lines, file, files).map_or(Place::Changed(file), Place::At)
    }
}

/// The run in `files[file]` that reads the same as `lines`, the nearest one.
pub fn place_lines(lines: &[DiffLine], file: usize, files: &[FileDiff]) -> Option<Spot> {
    let first = lines.first()?;
    let hunks = files.get(file)?.hunks.iter().enumerate();
    let runs = hunks.flat_map(|(hunk, h)| {
        let runs = h.lines.windows(lines.len()).enumerate();
        runs.map(move |(from, run)| (hunk, from, run))
    });
    runs.filter(|(_, _, run)| run.iter().zip(lines).all(|(a, b)| a.same_text(b)))
        .min_by_key(|(_, _, run)| run.first().map(|l| line_no(l).abs_diff(line_no(first))))
        .map(|(hunk, from, _)| Spot {
            file,
            hunk,
            from,
            to: from + lines.len() - 1,
        })
}

/// The queued comments as one message, sorted by file and line. None when
/// nothing waits, so an empty send sends nothing. Each comment quotes its
/// lines with git's signs; a removed line's number names the old file and
/// says so, so the worker never reads it against the new one.
pub fn batch(cwd: &str, notes: &[Note]) -> Option<String> {
    let mut queued: Vec<&Note> = queued(notes).collect();
    if queued.is_empty() {
        return None;
    }
    queued.sort_by_key(|n| (n.path.as_str(), n.lines.first().map(line_no)));
    let span = |(from, to): (u64, u64)| {
        if from == to {
            from.to_string()
        } else {
            format!("{from}-{to}")
        }
    };
    let s = if queued.len() == 1 { "" } else { "s" };
    let mut out = format!("Review of {cwd}: {} comment{s}", queued.len());
    for note in queued {
        out.push_str(&format!("\n\n{}", note.path));
        if let Some(new) = new_range(&note.lines) {
            out.push_str(&format!(":{}", span(new)));
        }
        if let Some(old) = removed_range(&note.lines) {
            out.push_str(&format!(" (removed {})", span(old)));
        }
        for line in &note.lines {
            out.push_str(&format!("\n{}{}", line.sign(), line.text()));
        }
        if !note.text.is_empty() {
            out.push_str(&format!("\n{}", note.text));
        }
    }
    Some(out)
}

/// The comments the next send takes.
pub fn queued(notes: &[Note]) -> impl Iterator<Item = &Note> {
    notes.iter().filter(|n| n.state == NoteState::Queued)
}

/// One diff's comments.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Shelf {
    id: DiffId,
    notes: Vec<Note>,
}

/// The file on disk.
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    version: u32,
    shelves: Vec<Shelf>,
}

/// Why the comments could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot read your saved diff comments, so new ones last until you quit: {0}")]
    Read(std::io::Error),
    #[error("your saved diff comments do not parse; they are kept in {}", .0.display())]
    SetAside(PathBuf),
    #[error("cannot save your diff comments: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("cannot save your diff comments: {0}")]
    Write(#[from] std::io::Error),
}

/// Every diff's comments. With no path it writes nothing, which is what a
/// shot and a test window get.
#[derive(Debug, Default)]
pub struct Store {
    path: Option<PathBuf>,
    shelves: Vec<Shelf>,
}

impl Store {
    /// Read the file. The store always opens: a file that does not parse is
    /// renamed aside, and one that cannot be read is never written over.
    pub fn open(path: PathBuf) -> (Store, Option<StoreError>) {
        let empty = |path| Store {
            path,
            shelves: Vec::new(),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (empty(Some(path)), None),
            Err(e) => return (empty(None), Some(StoreError::Read(e))),
        };
        match serde_json::from_str::<Saved>(&text) {
            Ok(saved) if saved.version == VERSION => {
                let store = Store {
                    path: Some(path),
                    shelves: saved.shelves,
                };
                (store, None)
            }
            _ => {
                let aside = free_name(&path);
                match std::fs::rename(&path, &aside) {
                    Ok(()) => (empty(Some(path)), Some(StoreError::SetAside(aside))),
                    Err(e) => (empty(None), Some(StoreError::Read(e))),
                }
            }
        }
    }

    pub fn notes(&self, id: &DiffId) -> &[Note] {
        let shelf = self.shelves.iter().find(|s| s.id == *id);
        shelf.map_or(&[], |s| &s.notes)
    }

    pub fn note(&self, id: &DiffId, note: u64) -> Option<&Note> {
        self.notes(id).iter().find(|n| n.id == note)
    }

    pub fn note_mut(&mut self, id: &DiffId, note: u64) -> Option<&mut Note> {
        let shelf = self.shelves.iter_mut().find(|s| s.id == *id)?;
        shelf.notes.iter_mut().find(|n| n.id == note)
    }

    /// Keep a new comment and return its id, unused by any other.
    pub fn add(
        &mut self,
        id: &DiffId,
        path: String,
        lines: Vec<DiffLine>,
        text: String,
        state: NoteState,
    ) -> u64 {
        let taken = self.shelves.iter().flat_map(|s| &s.notes).map(|n| n.id);
        let note = Note {
            id: taken.max().map_or(1, |n| n + 1),
            path,
            lines,
            text,
            state,
        };
        let new = note.id;
        self.put(id, note);
        new
    }

    /// Put a comment on its diff's shelf, a deleted one back in its place.
    pub fn put(&mut self, id: &DiffId, note: Note) {
        if !self.shelves.iter().any(|s| s.id == *id) {
            self.shelves.push(Shelf {
                id: id.clone(),
                notes: Vec::new(),
            });
        }
        if let Some(shelf) = self.shelves.iter_mut().find(|s| s.id == *id) {
            shelf.notes.push(note);
            shelf.notes.sort_by_key(|n| n.id);
        }
    }

    pub fn take(&mut self, id: &DiffId, note: u64) -> Option<Note> {
        let shelf = self.shelves.iter_mut().find(|s| s.id == *id)?;
        let at = shelf.notes.iter().position(|n| n.id == note)?;
        Some(shelf.notes.remove(at))
    }

    /// Drop the sent comments of a diff: their view closed or refreshed.
    /// True when there were any.
    pub fn drop_sent(&mut self, id: &DiffId) -> bool {
        let before = self.notes(id).len();
        if let Some(shelf) = self.shelves.iter_mut().find(|s| s.id == *id) {
            let sent = |n: &Note| matches!(n.state, NoteState::Sent { .. });
            shelf.notes.retain(|n| !sent(n));
        }
        self.notes(id).len() != before
    }

    /// Write the file, temp and rename, so a crash leaves the old one or
    /// the new one.
    pub fn save(&self) -> Result<(), StoreError> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let kept = self.shelves.iter().filter(|s| !s.notes.is_empty());
        let text = serde_json::to_string(&Saved {
            version: VERSION,
            shelves: kept.cloned().collect(),
        })?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        Ok(std::fs::rename(&tmp, path)?)
    }
}

/// The first `<file>.unreadable-<n>` no earlier rename took.
fn free_name(path: &Path) -> PathBuf {
    (1..)
        .map(|n| path.with_extension(format!("json.unreadable-{n}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.with_extension("json.unreadable"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::right_pane::parse_diff;

    const DIFF: &str = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -10,4 +10,5 @@ fn run() {
 fn run() {
-    old();
+    new();
+    more();
 }
 // end
";

    fn id() -> DiffId {
        DiffId {
            key: SessionKey {
                harness: "claude".into(),
                session_id: "a".into(),
                subagent: None,
            },
            cwd: "/repo".into(),
        }
    }

    fn lines(diff: &str, from: usize, to: usize) -> Vec<DiffLine> {
        let files = parse_diff(diff);
        let hunk = files.first().and_then(|f| f.hunks.first()).unwrap();
        hunk.lines.get(from..=to).unwrap().to_vec()
    }

    #[test]
    fn a_batch_quotes_each_range_in_file_order_and_leaves_drafts_out() {
        let mut store = Store::default();
        assert_eq!(batch("/repo", store.notes(&id())), None);
        let mut add = |lines, text: &str, state| {
            store.add(&id(), "src/app.rs".into(), lines, text.into(), state)
        };
        add(lines(DIFF, 4, 4), "", NoteState::Queued);
        add(lines(DIFF, 1, 3), "Why both?", NoteState::Queued);
        add(lines(DIFF, 0, 0), "not yet", NoteState::Draft);
        let sent = NoteState::Sent { to: "demo".into() };
        add(lines(DIFF, 0, 0), "done", sent);
        let want = "Review of /repo: 2 comments\n\
                    \n\
                    src/app.rs:11-12 (removed 11)\n\
                    -    old();\n\
                    +    new();\n\
                    +    more();\n\
                    Why both?\n\
                    \n\
                    src/app.rs:13\n \
                    }";
        assert_eq!(batch("/repo", store.notes(&id())).unwrap(), want);
        assert_eq!(
            range_label(&lines(DIFF, 1, 3)),
            "Lines 11 to 12 and 1 removed"
        );
        assert_eq!(range_label(&lines(DIFF, 1, 1)), "Removed line 11");
    }

    /// A refresh moves a comment with its lines, to the nearest copy, and
    /// says so when they changed or the file left.
    #[test]
    fn a_comment_follows_its_lines_through_a_new_read() {
        let note = |path: &str, lines| Note {
            id: 1,
            path: path.into(),
            lines,
            text: String::new(),
            state: NoteState::Queued,
        };
        let moved = "\
diff --git a/src/app.rs b/src/app.rs
--- a/src/app.rs
+++ b/src/app.rs
@@ -1,1 +1,2 @@
+    more();
 // top
@@ -20,1 +21,3 @@ fn run() {
 fn run() {
+    more();
+    last();
";
        let files = parse_diff(moved);
        let more = note("src/app.rs", lines(DIFF, 3, 3));
        let near = Spot {
            file: 0,
            hunk: 1,
            from: 1,
            to: 1,
        };
        assert_eq!(more.place(&files), Place::At(near));
        let changed = note("src/app.rs", lines(DIFF, 1, 2));
        assert_eq!(changed.place(&files), Place::Changed(0));
        assert_eq!(
            note("gone.rs", lines(DIFF, 1, 2)).place(&files),
            Place::Gone
        );
        assert_eq!(note("src/app.rs", vec![]).place(&files), Place::Changed(0));
    }

    #[test]
    fn a_file_that_does_not_parse_is_set_aside_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("fno-diff-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("diff-comments.json");
        std::fs::write(&path, "{ half").unwrap();
        let (mut store, why) = Store::open(path.clone());
        let Some(StoreError::SetAside(aside)) = why else {
            panic!("want the file set aside, got {why:?}")
        };
        store.add(
            &id(),
            "a.rs".into(),
            lines(DIFF, 0, 0),
            "kept".into(),
            NoteState::Queued,
        );
        store.save().unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ half");
        let (again, why) = Store::open(path);
        assert!(why.is_none());
        assert_eq!(again.notes(&id()), store.notes(&id()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
