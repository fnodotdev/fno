//! Which image references does a pane's viewport show? The answer rides each
//! frame as `Frame.images` (v143), for the client's thumbnails.
//!
//! A frame build only reads the cache ([`Spots::attach`]). A viewport whose
//! reference rows changed is looked up off the core loop through the click's
//! own resolver ([`image_refs`]), one lookup in flight per pane, and the
//! answer re-broadcasts the pane. A pane that names no image costs one scan
//! of its cells and no lookup.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Mutex;

use tokio::sync::mpsc;

use super::image_refs;
use super::pasted_images::{PaneSession, Stores};
use super::{Core, CoreMsg};
use crate::proto::{Frame, PaneImage};
use crate::vt::LinkWindow;

/// Spots one frame carries at most.
const MAX_SPOTS: usize = 8;
/// Cells one lookup starts from at most: prose can name many files.
const MAX_ANCHORS: usize = 24;
/// Rows either side of a reference row that can change what it resolves to.
const NEAR: usize = 2;
const EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

/// The lookup's two messages on the core loop.
pub(crate) enum SpotMsg {
    /// A frame found its reference rows changed: look them up.
    Want { pane: u64 },
    /// A lookup finished for the rows hashed to `key`.
    Found {
        pane: u64,
        key: u64,
        spots: Vec<PaneImage>,
    },
}

#[derive(Default)]
struct Entry {
    /// The reference rows `spots` answer.
    key: u64,
    spots: Vec<PaneImage>,
    busy: bool,
}

/// Per-pane spots. A frame is built through `&Core`, so the cache locks.
#[derive(Default)]
pub(super) struct Spots(Mutex<HashMap<u64, Entry>>);

impl Spots {
    /// Put `pane`'s current spots on `frame`: the cached ones when its
    /// reference rows are unchanged, else none, and ask for a lookup.
    pub(super) fn attach(&self, pane: u64, frame: &mut Frame, tx: &mpsc::Sender<CoreMsg>) {
        let key = rows_key(frame);
        let mut map = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if key == 0 && !map.contains_key(&pane) {
            return;
        }
        let entry = map.entry(pane).or_default();
        if entry.key == key {
            frame.images.clone_from(&entry.spots);
            return;
        }
        if !entry.busy {
            let want = CoreMsg::PaneImages(SpotMsg::Want { pane });
            // A full loop drops the ask, and the next frame asks again.
            entry.busy = tx.try_send(want).is_ok();
        }
    }

    pub(super) fn purge(&self, pane: u64) {
        let mut map = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        map.remove(&pane);
    }

    /// Keep a finished lookup. True when the pane should repaint.
    fn land(&self, pane: u64, key: u64, spots: Vec<PaneImage>) -> bool {
        let mut map = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        let Some(entry) = map.get_mut(&pane) else {
            return false;
        };
        entry.busy = false;
        let changed = entry.key != key || entry.spots != spots;
        (entry.key, entry.spots) = (key, spots);
        changed
    }

    fn idle(&self, pane: u64) {
        let mut map = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(entry) = map.get_mut(&pane) {
            entry.busy = false;
        }
    }
}

impl Core {
    pub(super) fn pane_images(&mut self, msg: SpotMsg) {
        match msg {
            SpotMsg::Want { pane } => self.look_up_spots(pane),
            SpotMsg::Found { pane, key, spots } => {
                if self.image_spots.land(pane, key, spots) {
                    self.broadcast_pane(pane);
                }
            }
        }
    }

    /// Start the off-loop lookup for `pane`'s viewport as it is now.
    fn look_up_spots(&mut self, pane: u64) {
        let Some(entry) = self.panes.get(&pane) else {
            return self.image_spots.idle(pane);
        };
        let frame = entry.vt.frame();
        let key = rows_key(&frame);
        // A remote portal prints another machine's paths.
        if key == 0 || self.is_remote_portal(pane) {
            if self.image_spots.land(pane, key, Vec::new()) {
                self.broadcast_pane(pane);
            }
            return;
        }
        let windows: Vec<LinkWindow> = anchors(&frame)
            .into_iter()
            .filter_map(|(row, col)| entry.vt.link_window(row, col))
            .collect();
        let cwd = crate::pane_cwd::live_or_spawn(entry.pty.child_pid(), &entry.cwd);
        let pasted = windows
            .iter()
            .any(|w| w.lines.iter().any(|l| l.chars.contains(&'[')));
        let session = pasted.then(|| self.pane_session(pane)).flatten();
        let tx = self.self_tx.clone();
        tokio::spawn(async move {
            let spots = tokio::task::spawn_blocking(move || {
                look_up(&windows, &cwd, session.as_ref(), &Stores::host())
            })
            .await
            .unwrap_or_default();
            let found = SpotMsg::Found { pane, key, spots };
            // A send fails only once the server is shutting down.
            tx.send(CoreMsg::PaneImages(found)).await.ok();
        });
    }
}

/// Every reference the windows name, resolved and verified, in reading
/// order. Blocking: it stats, reads image headers and may read a transcript.
fn look_up(
    windows: &[LinkWindow],
    cwd: &str,
    session: Option<&PaneSession>,
    stores: &Stores,
) -> Vec<PaneImage> {
    let mut out: Vec<PaneImage> = Vec::new();
    for window in windows {
        if out.len() >= MAX_SPOTS {
            break;
        }
        let Some(found) = image_refs::find_here(window, cwd) else {
            continue;
        };
        let (Some(&(row, col)), Some(&(end_row, end_col))) =
            (found.cells.first(), found.cells.last())
        else {
            continue;
        };
        if out.iter().any(|s| (s.row, s.col) == (row, col)) {
            continue;
        }
        let Ok(path) = image_refs::resolve(&found.source, session, stores) else {
            continue;
        };
        let Ok((width, height)) = image::image_dimensions(&path) else {
            continue;
        };
        let pasted = match &found.source {
            image_refs::ImageSource::Pasted(paste) => Some(paste.number),
            image_refs::ImageSource::File(_) => None,
        };
        out.push(PaneImage {
            row,
            col,
            end_row,
            end_col,
            width,
            height,
            key: content_key(&path),
            path: path.to_string_lossy().into_owned(),
            pasted,
        });
    }
    out
}

/// Path, size and mtime: a rewritten file gets a new key without a read.
fn content_key(path: &Path) -> String {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    if let Ok(meta) = std::fs::metadata(path) {
        meta.len().hash(&mut h);
        meta.modified().ok().hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

fn row_text(frame: &Frame, row: usize) -> String {
    let cols = usize::from(frame.cols);
    frame
        .cells
        .get(row * cols..(row + 1) * cols)
        .unwrap_or_default()
        .iter()
        .map(|cell| cell.c)
        .collect()
}

/// The char columns in one row where a reference can start a lookup: each
/// `[Image` and each image extension's dot.
fn row_anchors(text: &str) -> Vec<usize> {
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let chars: Vec<char> = text.chars().collect();
    // `to_lowercase` can change a char count; such a row names no image here.
    if lower.len() != chars.len() {
        return Vec::new();
    }
    let at = |i: usize, word: &str| {
        word.chars()
            .enumerate()
            .all(|(k, c)| lower.get(i + k) == Some(&c))
    };
    (0..chars.len())
        .filter(|&i| at(i, "[image ") || EXTS.iter().any(|ext| at(i, ext)))
        .collect()
}

/// The viewport cells lookups start from, top to bottom.
fn anchors(frame: &Frame) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    for row in 0..usize::from(frame.rows) {
        for col in row_anchors(&row_text(frame, row)) {
            out.push((row as u16, col as u16));
        }
    }
    out.truncate(MAX_ANCHORS);
    out
}

/// A hash of the rows holding a reference and the rows near them, with
/// their places; 0 when no row holds one.
fn rows_key(frame: &Frame) -> u64 {
    let rows = usize::from(frame.rows);
    let texts: Vec<String> = (0..rows).map(|row| row_text(frame, row)).collect();
    let marked: Vec<usize> = (0..rows)
        .filter(|&row| texts.get(row).is_some_and(|t| !row_anchors(t).is_empty()))
        .collect();
    if marked.is_empty() {
        return 0;
    }
    let mut h = DefaultHasher::new();
    frame.cols.hash(&mut h);
    for (row, text) in texts.iter().enumerate() {
        if marked.iter().any(|&m| m.abs_diff(row) <= NEAR) {
            (row, text).hash(&mut h);
        }
    }
    // 0 means "no reference", so a real hash never takes it.
    h.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Cell;

    fn frame(lines: &[&str]) -> Frame {
        let cols = 40;
        let mut cells = Vec::new();
        for line in lines {
            let mut chars: Vec<char> = line.chars().collect();
            chars.resize(cols, ' ');
            cells.extend(chars.into_iter().map(|c| Cell {
                c,
                ..Cell::default()
            }));
        }
        Frame {
            rows: lines.len() as u16,
            cols: cols as u16,
            cells,
            ..Frame::default()
        }
    }

    #[test]
    fn only_rows_that_name_an_image_key_a_lookup() {
        let plain = frame(&["$ ls", "notes.txt  src", "", "", "", "", "", "spinner"]);
        assert_eq!(rows_key(&plain), 0, "no reference, no lookup");
        assert!(anchors(&plain).is_empty());

        let shots = frame(&[
            "see shot.PNG and",
            "[Image #2] pasted",
            "",
            "",
            "",
            "",
            "",
            "spinner 1",
        ]);
        assert_eq!(anchors(&shots), vec![(0, 8), (1, 0)]);
        let key = rows_key(&shots);
        assert_ne!(key, 0);
        let mut spun = shots.clone();
        spun.cells.get_mut(7 * 40 + 8).expect("row 7").c = '2';
        assert_eq!(rows_key(&spun), key, "a far row changing keeps the spots");
        let mut near = shots.clone();
        near.cells.get_mut(2 * 40).expect("row 2").c = 'x';
        assert_ne!(rows_key(&near), key, "a near row can change a hard wrap");
        let scrolled = frame(&["", "see shot.PNG and", "[Image #2] pasted"]);
        assert_ne!(rows_key(&scrolled), key, "a moved reference looks up again");
    }
}
