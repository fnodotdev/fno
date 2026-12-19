//! The Changes view: one worktree's changed files, the diff of the file under
//! the cursor, its file tree, and a commit of the marked files. It takes the
//! file viewer's panel. See docs/architecture/mux-changes.md.

use super::backlog_board::pr_review::{divide, gutter_digits, row_lines, status_word};
use super::backlog_board::{BoardMsg, BoardTx};
use super::file_viewer::clean;
use super::input_field::{FieldEvent, InputField};
use super::input_folds::{fold_modal_keys, ModalKey};
use super::*;
use crate::cursor::{cursor_style, resting_band_style};
use crate::pr_diff::FileStatus;
use crate::text_style::TSeg;
use crate::worktree_changes::{self, ChangedFile, Changes, ChangesError, Committed, Scope};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering as Atomic};

const MESSAGE_CHARS: usize = 200;
/// At this panel width the list sits left of the preview, not above it.
const BESIDE_AT: usize = 100;
/// The title and tab rows above the body, and the two rows under it.
const HEADER_ROWS: usize = 2;
const FOOT_ROWS: usize = 2;

const LIST_HINT: &str = "space mark \u{b7} c commit \u{b7} tab next \u{b7} esc close";
const BRANCH_HINT: &str = "enter diff \u{b7} tab next \u{b7} r reread \u{b7} esc close";
const TREE_HINT: &str = "enter open \u{b7} tab next \u{b7} r reread \u{b7} esc close";
const EMPTY_HINT: &str = "tab next \u{b7} r reread \u{b7} esc close";
const PREVIEW_HINT: &str = "j/k scroll \u{b7} esc back to the list";
const COMMIT_HINT: &str = "enter commits \u{b7} esc keeps the text";
/// Every key, for `?`: the foot row shows four at most.
const ALL_KEYS: &str = "j/k move \u{b7} PgUp/PgDn page \u{b7} enter open \u{b7} space mark \u{b7} c commit \u{b7} tab next \u{b7} r reread \u{b7} esc close";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Uncommitted,
    Branch,
    Files,
}

const TABS: [Tab; 3] = [Tab::Uncommitted, Tab::Branch, Tab::Files];

impl Tab {
    fn next(self) -> Tab {
        match self {
            Tab::Uncommitted => Tab::Branch,
            Tab::Branch => Tab::Files,
            Tab::Files => Tab::Uncommitted,
        }
    }
}

/// One read of the worktree: every tab comes from the same pass.
#[derive(Debug)]
pub(crate) struct Snapshot {
    uncommitted: Result<Changes, ChangesError>,
    branch: Result<Changes, ChangesError>,
    files: Result<Vec<String>, ChangesError>,
}

fn snapshot(dir: &Path) -> Snapshot {
    Snapshot {
        uncommitted: worktree_changes::read(dir, Scope::Uncommitted),
        branch: worktree_changes::read(dir, Scope::Branch),
        files: worktree_changes::files(dir),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TreeRow {
    path: String,
    depth: usize,
    /// `Some(open)` on a folder.
    folder: Option<bool>,
}

/// What a finished task sends back to the UI loop.
pub(crate) enum Landed {
    Read(u64, Box<Snapshot>),
    /// A second passed under a running commit: repaint only.
    Tick,
    Committed(u64, Result<Committed, ChangesError>),
}

pub(crate) struct ChangesView {
    /// Which opening this is, so a late answer never lands on another row.
    id: u64,
    /// The row's name, until the worktree answers with its own.
    name: String,
    dir: Option<PathBuf>,
    /// Why there is nothing to read.
    blocked: Option<String>,
    shown: Option<Box<Snapshot>>,
    want: bool,
    reading: bool,
    tab: Tab,
    /// The cursor's row on each tab, in `TABS` order.
    cursor: [usize; 3],
    in_preview: bool,
    /// The preview's first line: a row, and a line inside it once it wraps.
    scroll: (usize, usize),
    /// The preview's width at the last paint, which decides where rows wrap.
    preview_w: AtomicUsize,
    /// Paths taken out of the commit; every other changed file is in it.
    left_out: HashSet<String>,
    open_folders: HashSet<String>,
    tree: Vec<TreeRow>,
    message: String,
    input: Option<InputField>,
    commit: Option<(String, Vec<ChangedFile>)>,
    committing: Option<Instant>,
    /// git's words from the last refused commit.
    failed: Option<String>,
    warned: bool,
    /// The next file that opens came from the tree, so it sits over the view.
    pub(super) opening: bool,
    esc: Vec<u8>,
    pub(super) focused: bool,
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn files_word(n: usize) -> String {
    format!("{n} file{}", plural(n))
}

/// The visible rows of the tree. The paths are sorted, so a folder's files
/// follow its row.
fn tree_rows(files: &[String], open: &HashSet<String>) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for path in files {
        let folders = path.match_indices('/').map(|(at, _)| &path[..at]);
        let mut depth = 0;
        let mut hidden = false;
        for folder in folders {
            let is_open = open.contains(folder);
            if seen.insert(folder) {
                rows.push(TreeRow {
                    path: folder.to_string(),
                    depth,
                    folder: Some(is_open),
                });
            }
            depth += 1;
            if !is_open {
                hidden = true;
                break;
            }
        }
        if !hidden {
            rows.push(TreeRow {
                path: path.clone(),
                depth,
                folder: None,
            });
        }
    }
    rows
}

impl ChangesView {
    fn new(name: String) -> ChangesView {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        ChangesView {
            id: NEXT.fetch_add(1, Atomic::Relaxed),
            name,
            dir: None,
            blocked: None,
            shown: None,
            want: false,
            reading: false,
            tab: Tab::Uncommitted,
            cursor: [0; 3],
            in_preview: false,
            scroll: (0, 0),
            preview_w: AtomicUsize::new(usize::MAX),
            left_out: HashSet::new(),
            open_folders: HashSet::new(),
            tree: Vec::new(),
            message: String::new(),
            input: None,
            commit: None,
            committing: None,
            failed: None,
            warned: false,
            opening: false,
            esc: Vec::new(),
            focused: true,
        }
    }

    pub(super) fn typing(&self) -> bool {
        self.input.is_some()
    }

    /// Whether closing now would lose typed text. A running commit holds its
    /// own copy.
    pub(super) fn has_text(&self) -> bool {
        let typed = self.input.as_ref().is_some_and(|f| !f.is_empty());
        self.committing.is_none() && (typed || !self.message.is_empty())
    }

    /// The keyboard came back: what it shows may be old.
    pub(super) fn refocus(&mut self, focused: bool) {
        self.want |= focused && !self.focused;
        self.focused = focused;
    }

    fn changes(&self) -> Option<&Result<Changes, ChangesError>> {
        let shown = self.shown.as_ref()?;
        match self.tab {
            Tab::Uncommitted => Some(&shown.uncommitted),
            Tab::Branch => Some(&shown.branch),
            Tab::Files => None,
        }
    }

    /// The changed files the open tab lists; none on the Files tab.
    fn listed(&self) -> &[ChangedFile] {
        match self.changes() {
            Some(Ok(changes)) => &changes.files,
            _ => &[],
        }
    }

    fn at(&self) -> usize {
        let [uncommitted, branch, files] = self.cursor;
        match self.tab {
            Tab::Uncommitted => uncommitted,
            Tab::Branch => branch,
            Tab::Files => files,
        }
    }

    fn set_at(&mut self, to: usize) {
        let [uncommitted, branch, files] = &mut self.cursor;
        *match self.tab {
            Tab::Uncommitted => uncommitted,
            Tab::Branch => branch,
            Tab::Files => files,
        } = to;
    }

    fn file(&self) -> Option<&ChangedFile> {
        self.listed().get(self.at())
    }

    fn rows(&self) -> usize {
        match self.tab {
            Tab::Files => self.tree.len(),
            _ => self.listed().len(),
        }
    }

    fn path_at(&self) -> Option<String> {
        match self.tab {
            Tab::Files => self.tree.get(self.at()).map(|r| r.path.clone()),
            _ => self.file().map(|f| f.path().to_string()),
        }
    }

    /// Put the cursor back on `path`, or keep it inside the list.
    fn seek(&mut self, path: Option<&str>) {
        let found = path.and_then(|path| match self.tab {
            Tab::Files => self.tree.iter().position(|r| r.path == path),
            _ => self.listed().iter().position(|f| f.path() == path),
        });
        let last = self.rows().saturating_sub(1);
        self.set_at(found.unwrap_or(self.at()).min(last));
    }

    fn rebuild_tree(&mut self) {
        self.tree = match self.shown.as_ref().map(|s| &s.files) {
            Some(Ok(files)) => tree_rows(files, &self.open_folders),
            _ => Vec::new(),
        };
    }

    fn load(&mut self, snapshot: Box<Snapshot>) {
        let tab = self.tab;
        let held = TABS.map(|t| {
            self.tab = t;
            self.path_at()
        });
        self.shown = Some(snapshot);
        self.rebuild_tree();
        for (t, path) in TABS.into_iter().zip(held) {
            self.tab = t;
            self.seek(path.as_deref());
        }
        self.tab = tab;
        let last = self.preview_rows().saturating_sub(1);
        if self.scroll.0 > last {
            self.scroll = (last, 0);
        }
    }

    /// The files a commit would take.
    fn marked(&self) -> impl Iterator<Item = &ChangedFile> {
        let changes = self
            .shown
            .as_ref()
            .and_then(|s| s.uncommitted.as_ref().ok());
        let files = changes.into_iter().flat_map(|c| &c.files);
        files.filter(move |f| !self.left_out.contains(f.path()))
    }

    fn branch(&self) -> &str {
        match self.shown.as_ref().map(|s| &s.uncommitted) {
            Some(Ok(changes)) => &changes.branch,
            _ => "no branch",
        }
    }

    fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.in_preview = false;
        self.scroll = (0, 0);
        self.failed = None;
    }

    fn preview_rows(&self) -> usize {
        match (&self.failed, self.file()) {
            (Some(words), _) => 1 + words.lines().count(),
            (None, Some(f)) => 1 + usize::from(f.note.is_some()) + f.diff.rows.len(),
            (None, None) => 0,
        }
    }

    fn gutter(&self) -> usize {
        self.file().map_or(1, |f| gutter_digits(&f.diff.rows))
    }

    /// The preview's row `at` in lines of at most `w` columns: git's words
    /// after a failed commit, else the diff of the file under the cursor.
    fn preview_row(&self, at: usize, digits: usize, w: usize) -> Option<Vec<TLine>> {
        if let Some(words) = &self.failed {
            let line = match at {
                0 => TLine::line(TextStyle::ERROR, "Git refused the commit"),
                _ => TLine::plain(clean(words.lines().nth(at - 1)?)),
            };
            return Some(line.wrap(w));
        }
        let file = self.file()?;
        if at == 0 {
            let word = match file.untracked {
                true => "not tracked yet",
                false => status_word(file.diff.status),
            };
            let room = w.saturating_sub(word.len() + 3);
            let head = format!("{} ({word})", fit_path(file.path(), room));
            return Some(vec![TLine::head(head)]);
        }
        match &file.note {
            Some(note) if at == 1 => Some(TLine::meta(clean(note)).wrap(w)),
            note => {
                let row = file.diff.rows.get(at - 1 - usize::from(note.is_some()))?;
                Some(row_lines(row, false, digits, w))
            }
        }
    }

    /// Scroll by lines on screen, so no part of a wrapped row is out of reach.
    fn scroll_by(&mut self, by: isize) {
        let (digits, w) = (self.gutter(), self.preview_w.load(Atomic::Relaxed));
        let tall = |at| {
            self.preview_row(at, digits, w)
                .map_or(0, |lines| lines.len())
        };
        let (mut row, mut line) = self.scroll;
        for _ in 0..by.unsigned_abs() {
            if by > 0 && line + 1 < tall(row) {
                line += 1;
            } else if by > 0 && tall(row + 1) > 0 {
                (row, line) = (row + 1, 0);
            } else if by < 0 && line > 0 {
                line -= 1;
            } else if by < 0 && row > 0 {
                row -= 1;
                line = tall(row).saturating_sub(1);
            } else {
                break;
            }
        }
        self.scroll = (row, line);
    }

    pub(super) fn step(&mut self, by: isize) {
        let moved = |at: usize, len: usize| {
            (at as isize + by).clamp(0, len.saturating_sub(1) as isize) as usize
        };
        if self.in_preview {
            return self.scroll_by(by);
        }
        let to = moved(self.at(), self.rows());
        if to != self.at() {
            self.set_at(to);
            self.scroll = (0, 0);
            self.failed = None;
        }
    }

    /// Queue the commit, or say why not. A refusal keeps the line open.
    fn submit(&mut self, text: String) -> Option<&'static str> {
        if text.is_empty() {
            return Some("write a message first: nothing is committed");
        }
        if self.committing.is_some() {
            return None;
        }
        if self.want || self.reading {
            return Some("the worktree is read again: press enter once it shows");
        }
        let files: Vec<ChangedFile> = self.marked().cloned().collect();
        if files.is_empty() {
            return Some("no file is marked: space marks one");
        }
        self.message = text.clone();
        self.input = None;
        self.failed = None;
        self.commit = Some((text, files));
        self.committing = Some(Instant::now());
        None
    }

    fn open_line(&mut self) {
        let field = InputField::new("what this commit does", MESSAGE_CHARS);
        self.input = Some(field.with_text(&self.message));
    }
}

/// Whether text typed in the view stops another file or review from taking
/// its place, with the notice that says so.
pub(super) fn holds(view: &mut View) -> bool {
    let held = view.viewer.changes.as_ref().is_some_and(|c| c.has_text());
    if held {
        view.set_notice("a commit message is waiting: commit it or close the view first".into());
    }
    held
}

/// `prefix+D`: open the view on the focused pane's agent, or close it. The
/// caller sends what comes back.
pub(super) fn toggle(view: &mut View) -> Vec<ClientMsg> {
    if view.viewer.changes.is_some() {
        if !may_close(view) {
            return Vec::new();
        }
        view.viewer.clear();
        return vec![file_viewer::resized(view)];
    }
    let focus = view.layout.focus;
    let on_pane = |a: &&AgentRow| a.pane_id == Some(focus);
    let row = view.layout.agents.iter().find(on_pane).cloned();
    let row = row.unwrap_or_else(|| AgentRow {
        name: "this pane".into(),
        pane_id: Some(focus),
        ..Default::default()
    });
    open_row(view, &row)
}

/// The row menu's Diff: open the view on that row's worktree. The caller
/// sends what comes back.
pub(super) fn open_row(view: &mut View, row: &AgentRow) -> Vec<ClientMsg> {
    if holds(view) || file_viewer::unsent_comments(view) {
        return Vec::new();
    }
    if !view
        .server_proto
        .is_some_and(|v| v >= crate::proto::CHANGES_PROTO)
    {
        server_skew::offer_server_restart(view, "the Changes view");
        return Vec::new();
    }
    let mut changes = ChangesView::new(row.name.clone());
    let ask = Command::ChangesDir {
        agent: Some(row.name.clone()),
        pane: row.pane_id,
        seq: changes.id,
    };
    let mut send = Vec::new();
    match &row.remote {
        Some(remote) => {
            let host = &remote.host;
            changes.blocked = Some(format!("these files are on {host}: open the view there"));
        }
        None => send.push(ClientMsg::Command(ask)),
    }
    view.viewer.clear();
    view.viewer.changes = Some(changes);
    view.region_owner = region_focus::RegionOwner::Pane;
    send.push(file_viewer::resized(view));
    send
}

/// The server named the directory, or refused.
pub(super) fn answered(view: &mut View, seq: u64, dir: Option<String>, why: String) {
    let Some(changes) = view.viewer.changes.as_mut().filter(|c| c.id == seq) else {
        return;
    };
    match dir {
        Some(dir) => {
            changes.dir = Some(dir.into());
            changes.want = true;
        }
        None => changes.blocked = Some(why),
    }
}

/// Start the view's queued work off the UI loop. Runs each run-loop turn.
pub(crate) fn kick(view: &mut View, tx: &BoardTx) {
    let Some(changes) = view.viewer.changes.as_mut() else {
        return;
    };
    let Some(dir) = changes.dir.clone() else {
        return;
    };
    let id = changes.id;
    let send = |tx: &BoardTx, landed| {
        // A closed channel means the client is gone, and the view with it.
        tx.send((0, BoardMsg::Changes(landed))).ok();
    };
    // The commit goes first: it reads the worktree itself, and the read that
    // follows it is the one worth showing.
    if let Some((message, files)) = changes.commit.take() {
        let tx = tx.clone();
        tokio::spawn(async move {
            let work = tokio::task::spawn_blocking(move || {
                worktree_changes::commit(&dir, &message, &files)
            });
            tokio::pin!(work);
            let done = loop {
                tokio::select! {
                    done = &mut work => break done,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => send(&tx, Landed::Tick),
                }
            };
            let done = done.unwrap_or_else(|e| Err(ChangesError::Git(e.to_string())));
            send(&tx, Landed::Committed(id, done));
        });
        return;
    }
    if changes.want && !changes.reading && changes.committing.is_none() {
        changes.want = false;
        changes.reading = true;
        let tx = tx.clone();
        tokio::task::spawn_blocking(move || {
            send(&tx, Landed::Read(id, Box::new(snapshot(&dir))));
        });
    }
}

pub(crate) fn land(view: &mut View, landed: Landed) {
    let open = view.viewer.changes.as_mut();
    match landed {
        Landed::Tick => {}
        Landed::Read(id, snapshot) => {
            if let Some(changes) = open.filter(|c| c.id == id) {
                changes.reading = false;
                changes.load(snapshot);
            }
        }
        Landed::Committed(id, done) => {
            let open = open.filter(|c| c.id == id);
            let notice = match &done {
                Ok(c) => format!(
                    "committed {} {} ({})",
                    c.sha,
                    c.subject,
                    files_word(c.files)
                ),
                Err(e) => {
                    let said = e.to_string();
                    let first = said.lines().next().unwrap_or("git refused");
                    format!("nothing committed: {}", clean(first))
                }
            };
            if let Some(changes) = open {
                changes.committing = None;
                changes.want = true;
                match done {
                    Ok(_) => changes.message.clear(),
                    Err(e) => {
                        changes.open_line();
                        changes.tab = Tab::Uncommitted;
                        if let ChangesError::ChangedSince(paths) = &e {
                            changes.seek(paths.first().map(String::as_str));
                        } else {
                            changes.failed = Some(e.to_string());
                        }
                        changes.scroll = (0, 0);
                    }
                }
            }
            view.set_notice(notice);
        }
    }
}

/// Whether the view may close now: typed text warns once first.
fn may_close(view: &mut View) -> bool {
    let Some(changes) = view.viewer.changes.as_mut() else {
        return true;
    };
    if !changes.has_text() || changes.warned {
        return true;
    }
    changes.warned = true;
    view.set_notice("a commit message is not committed: close again to drop it".into());
    false
}

fn input_keys(changes: &mut ChangesView, bytes: &[u8]) -> Option<&'static str> {
    let field = changes.input.as_mut()?;
    // A lone Esc chunk acts at once, as it does in the review.
    let events = if bytes == [0x1b] {
        vec![FieldEvent::Cancel]
    } else {
        field.feed(bytes)
    };
    for event in events {
        match event {
            FieldEvent::Submit(text) => {
                if let Some(why) = changes.submit(text) {
                    return Some(why);
                }
            }
            FieldEvent::Cancel => {
                if let Some(field) = changes.input.take() {
                    changes.message = field.text().to_string();
                }
            }
            FieldEvent::Tab | FieldEvent::Up | FieldEvent::Down => {}
        }
    }
    None
}

/// The view's keys. Returns a file the tree wants open. A close leaves
/// `view.viewer.changes` empty, and the caller gives the columns back.
pub(super) fn keys(view: &mut View, bytes: &[u8]) -> Option<PathBuf> {
    let page = (view.term.0 as isize / 2).max(1);
    let changes = view.viewer.changes.as_mut()?;
    if changes.input.is_some() {
        if let Some(why) = input_keys(changes, bytes) {
            view.set_notice(why.into());
        }
        return None;
    }
    let tokens = if bytes == [0x1b] && changes.esc.is_empty() {
        vec![ModalKey::Esc]
    } else {
        fold_modal_keys(&mut changes.esc, bytes)
    };
    for token in tokens {
        let changes = view.viewer.changes.as_mut()?;
        let back = matches!(token, ModalKey::Esc | ModalKey::Byte(b'q'));
        if back && changes.in_preview {
            changes.in_preview = false;
            continue;
        }
        if back || matches!(token, ModalKey::Byte(b'D')) {
            if may_close(view) {
                view.viewer.changes = None;
                return None;
            }
            continue;
        }
        changes.warned = false;
        match token {
            ModalKey::Up | ModalKey::Byte(b'k') => changes.step(-1),
            ModalKey::Down | ModalKey::Byte(b'j') => changes.step(1),
            ModalKey::PageUp => changes.step(-page),
            ModalKey::PageDown => changes.step(page),
            ModalKey::Byte(b'\t') => changes.show_tab(changes.tab.next()),
            // Two steps on is one step back.
            ModalKey::BackTab => changes.show_tab(changes.tab.next().next()),
            ModalKey::Byte(b'r') => {
                changes.failed = None;
                changes.want = true;
            }
            ModalKey::Byte(b' ') if changes.tab == Tab::Uncommitted => {
                if let Some(path) = changes.path_at() {
                    if !changes.left_out.remove(&path) {
                        changes.left_out.insert(path);
                    }
                }
            }
            ModalKey::Byte(b'c') if changes.committing.is_some() => {
                view.set_notice("a commit is running: wait for its answer".into());
            }
            ModalKey::Byte(b'c') if changes.tab != Tab::Uncommitted => {
                view.set_notice("commit from the Uncommitted tab".into());
            }
            ModalKey::Byte(b'c') if changes.listed().is_empty() => {
                view.set_notice("nothing uncommitted to commit".into());
            }
            ModalKey::Byte(b'c') => changes.open_line(),
            ModalKey::Enter if changes.tab == Tab::Files => {
                let row = changes.tree.get(changes.at())?.clone();
                if row.folder.is_none() {
                    let top = changes.shown.as_ref()?.uncommitted.as_ref().ok()?;
                    let path = top.top.join(row.path);
                    changes.opening = true;
                    return Some(path);
                }
                if !changes.open_folders.remove(&row.path) {
                    changes.open_folders.insert(row.path);
                }
                changes.rebuild_tree();
            }
            ModalKey::Enter => changes.in_preview = changes.preview_rows() > 0,
            ModalKey::Byte(b'?') => view.set_notice(ALL_KEYS.into()),
            _ => {}
        }
    }
    None
}

fn seg(text: impl Into<String>, role: TextStyle) -> TSeg {
    TSeg {
        text: text.into(),
        role,
    }
}

/// A path cut at its front, so the file's own name stays in view.
fn fit_path(path: &str, w: usize) -> String {
    let path = clean(path);
    let mut used = chrome::str_cols(&path);
    if used <= w {
        return path;
    }
    let kept = path.chars().skip_while(|c| {
        let drop = used + 1 > w;
        used -= chrome::char_cols(*c);
        drop
    });
    std::iter::once('\u{2026}').chain(kept).collect()
}

fn status_letter(file: &ChangedFile) -> &'static str {
    match file.diff.status {
        _ if file.untracked => "?",
        FileStatus::Modified => "M",
        FileStatus::Added => "A",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
        FileStatus::Binary => "B",
    }
}

/// The widths the file rows on screen share, so their counts line up.
struct Columns {
    path: usize,
    added: usize,
    removed: usize,
}

impl Columns {
    fn of(files: &[ChangedFile], marks: bool, w: usize) -> Columns {
        let widest = |of: fn(&ChangedFile) -> usize| files.iter().map(of).max().unwrap_or(0);
        let added = widest(|f| f.added.to_string().len() + 1);
        let removed = widest(|f| f.removed.to_string().len() + 1);
        // The status letter, the two gaps, and the mark box when there is one.
        let taken = 4 + added + removed + if marks { 4 } else { 0 };
        let path = widest(|f| chrome::str_cols(&clean(f.path())));
        Columns {
            path: path.min(w.saturating_sub(taken)),
            added,
            removed,
        }
    }
}

fn file_line(changes: &ChangesView, file: &ChangedFile, columns: &Columns) -> TLine {
    let mut segs = Vec::new();
    if changes.tab == Tab::Uncommitted {
        segs.push(match changes.left_out.contains(file.path()) {
            true => seg("[ ] ", TextStyle::Help),
            false => seg("[x] ", TextStyle::Badge),
        });
    }
    let path = fit_path(file.path(), columns.path);
    let gap = " ".repeat(columns.path.saturating_sub(chrome::str_cols(&path)));
    let count = |sign: char, n: usize, width: usize, role| {
        let role = if n == 0 { TextStyle::Meta } else { role };
        let text = format!("{sign}{n}");
        seg(format!(" {text:>width$}"), role)
    };
    segs.extend([
        seg(format!("{} ", status_letter(file)), TextStyle::Help),
        seg(format!("{path}{gap}"), TextStyle::Item),
        count('+', file.added, columns.added, TextStyle::Added),
        count('-', file.removed, columns.removed, TextStyle::Removed),
    ]);
    TLine::of(&segs)
}

fn tree_line(row: &TreeRow) -> TLine {
    let name = row.path.rsplit('/').next().unwrap_or(&row.path);
    let (mark, role) = match row.folder {
        Some(true) => ("\u{25be} ", TextStyle::Value),
        Some(false) => ("\u{25b8} ", TextStyle::Value),
        None => ("  ", TextStyle::Item),
    };
    let indent = "  ".repeat(row.depth);
    TLine::of(&[seg(format!("{indent}{mark}{}", clean(name)), role)])
}

/// What the body says when the open tab has no rows.
fn empty_words(changes: &ChangesView) -> String {
    if let Some(why) = &changes.blocked {
        return why.clone();
    }
    let Some(shown) = &changes.shown else {
        return "Reading the changes".into();
    };
    let said = match changes.tab {
        Tab::Files => shown.files.as_ref().err(),
        _ => changes.changes().and_then(|c| c.as_ref().err()),
    };
    if let Some(e) = said {
        return e.to_string();
    }
    match (changes.tab, &shown.branch) {
        (Tab::Uncommitted, Ok(branch)) if !branch.files.is_empty() => format!(
            "Nothing uncommitted. The Branch tab has {}: press tab.",
            files_word(branch.files.len())
        ),
        (Tab::Uncommitted, _) => "Nothing uncommitted".into(),
        (Tab::Branch, _) => "This branch changes nothing yet".into(),
        (Tab::Files, _) => "No files here".into(),
    }
}

fn title(changes: &ChangesView) -> String {
    let Some(shown) = &changes.shown else {
        return format!("changes \u{b7} {}", clean(&changes.name));
    };
    // The Files tab keeps the uncommitted totals: they are the worktree's.
    let side = match changes.tab {
        Tab::Branch => &shown.branch,
        _ => &shown.uncommitted,
    };
    let Ok(side) = side else {
        return format!("changes \u{b7} {}", clean(&changes.name));
    };
    let folder = side.top.file_name().unwrap_or_default().to_string_lossy();
    let (added, removed) = side.totals();
    format!(
        "{} \u{b7} {} \u{b7} {} changed \u{b7} +{added} -{removed}",
        clean(&folder),
        clean(&side.branch),
        side.files.len(),
    )
}

fn tabs_line(changes: &ChangesView) -> TLine {
    let count = |tab| {
        let shown = changes.shown.as_ref()?;
        match tab {
            Tab::Uncommitted => shown.uncommitted.as_ref().ok().map(|c| c.files.len()),
            Tab::Branch => shown.branch.as_ref().ok().map(|c| c.files.len()),
            Tab::Files => shown.files.as_ref().ok().map(Vec::len),
        }
    };
    let cells = TABS.map(|tab| {
        let name = match tab {
            Tab::Uncommitted => "Uncommitted",
            Tab::Branch => "Branch",
            Tab::Files => "Files",
        };
        let role = match tab == changes.tab {
            true => TextStyle::Tab,
            false => TextStyle::Help,
        };
        match count(tab) {
            Some(n) => seg(format!(" {name} {n} "), role),
            None => seg(format!(" {name} "), role),
        }
    });
    TLine::of(&cells)
}

/// The preview's lines from the scroll down.
fn preview(changes: &ChangesView, h: usize, w: usize) -> Vec<TLine> {
    changes.preview_w.store(w, Atomic::Relaxed);
    let (digits, (row, line)) = (changes.gutter(), changes.scroll);
    (row..)
        .map_while(|at| changes.preview_row(at, digits, w))
        .flatten()
        .skip(line)
        .take(h)
        .collect()
}

/// The part of the commit line that keeps its cursor in view.
fn input_tail(field: &InputField, w: usize) -> String {
    let shown: Vec<char> = field.display().chars().collect();
    let at = shown.iter().position(|c| *c == '\u{258f}').unwrap_or(0);
    let from = (at + 1).saturating_sub(w);
    shown.iter().skip(from).collect()
}

fn foot(changes: &ChangesView, w: usize) -> [TLine; FOOT_ROWS] {
    let count = changes.marked().count();
    if let Some(since) = changes.committing {
        let secs = since.elapsed().as_secs();
        let words = format!("committing {} \u{b7} {secs}s", files_word(count));
        return [
            TLine::line(TextStyle::WARN, words),
            TLine::meta("the commit keeps running if you close the view"),
        ];
    }
    if let Some(field) = &changes.input {
        let label = format!(
            "commit {} to {}  ",
            files_word(count),
            clean(changes.branch())
        );
        return [
            TLine::of(&[
                seg(label, TextStyle::Section),
                seg(COMMIT_HINT, TextStyle::Help),
            ]),
            TLine::plain(format!("> {}", input_tail(field, w.saturating_sub(3)))),
        ];
    }
    let hint = match (changes.in_preview, changes.tab) {
        (true, _) => PREVIEW_HINT,
        _ if changes.rows() == 0 => EMPTY_HINT,
        (_, Tab::Uncommitted) => LIST_HINT,
        (_, Tab::Branch) => BRANCH_HINT,
        (_, Tab::Files) => TREE_HINT,
    };
    let state = match changes.tab {
        Tab::Uncommitted if !changes.listed().is_empty() => {
            let of = changes.listed().len();
            let kept = match changes.message.is_empty() {
                true => "",
                false => " \u{b7} a message is waiting: c edits it",
            };
            format!("{count} of {} marked{kept}", files_word(of))
        }
        _ => String::new(),
    };
    [
        TLine::line(TextStyle::Help, state),
        TLine::line(TextStyle::Help, hint),
    ]
}

/// Paint into `rect` (top, left, h, w). `divider` is the panel's drag edge,
/// as the review's is.
pub(super) fn paint(
    changes: &ChangesView,
    cells: &mut [Cell],
    rows: usize,
    cols: usize,
    rect: (usize, usize, usize, usize),
    divider: Option<bool>,
    theme: &Theme,
) {
    let (top, left, h, w) = rect;
    if h < HEADER_ROWS + FOOT_ROWS + 2 || w < 2 || top + h > rows || left + w > cols {
        return;
    }
    let (top, left, h, w) = divide(cells, cols, rect, divider, theme);
    let text_w = |w: usize| w - 2 * chrome::side_pad(w);
    let title = chrome::fit_ellipsis(&title(changes), text_w(w));
    let title = format!("{}{title}", " ".repeat(chrome::side_pad(w)));
    let focused = changes.focused;
    backlog_style::paint_title_row(cells, rows, cols, top, left, w, &title, focused, theme);
    // The row the keys act on is the cursor; with the keys in the preview or
    // in a pane, the open file only rests.
    let band = match focused && !changes.in_preview {
        true => cursor_style(theme),
        false => resting_band_style(theme),
    };
    let mut panel = |(top, left, h, w): (usize, usize, usize, usize), lines: Vec<TLine>| {
        let lines: Vec<TLine> = lines.into_iter().map(|l| l.inset(w)).collect();
        let at = (left, top, w, h);
        backlog_style::paint_panel_banded(cells, rows, cols, at, &lines, None, band, theme);
    };
    panel((top + 1, left, 1, w), vec![tabs_line(changes)]);
    let body_top = top + HEADER_ROWS;
    let body_h = h - HEADER_ROWS - FOOT_ROWS;
    let foot = foot(changes, text_w(w)).to_vec();
    panel((body_top + body_h, left, FOOT_ROWS, w), foot);

    let whole = (body_top, left, body_h, w);
    let count = changes.rows();
    if count == 0 {
        let words = TLine::plain(clean(&empty_words(changes)));
        return panel(whole, words.wrap(text_w(w)));
    }
    // The gap between the list and the preview is the panel's own.
    panel(whole, Vec::new());
    let (list, view) = if changes.tab == Tab::Files {
        (whole, None)
    } else if w >= BESIDE_AT {
        let list_w = (w * 2 / 5).min(60);
        let rest = (body_top, left + list_w + 1, body_h, w - list_w - 1);
        ((body_top, left, body_h, list_w), Some(rest))
    } else {
        let list_h = count.min((body_h / 3).max(1));
        let below = list_h + 1;
        let rest = (body_top + below, left, body_h.saturating_sub(below), w);
        ((body_top, left, list_h, w), Some(rest))
    };
    // Only the rows on screen are built: a tree can hold a whole repository.
    let at = changes.at();
    let first = (at + 1)
        .saturating_sub(list.2)
        .min(count.saturating_sub(list.2));
    let shown = first..count.min(first + list.2);
    let files = changes.listed().get(shown.clone()).unwrap_or_default();
    let columns = Columns::of(files, changes.tab == Tab::Uncommitted, text_w(list.3));
    let lines = shown.filter_map(|i| {
        let mut line = match changes.tab {
            Tab::Files => tree_line(changes.tree.get(i)?),
            _ => file_line(changes, changes.listed().get(i)?, &columns),
        };
        line.band = i == at;
        Some(line)
    });
    panel(list, lines.collect());
    if let Some(at) = view {
        panel(at, preview(changes, at.2, text_w(at.3)));
    }
}

/// The states `fno mux serve --snapshot` shoots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shot {
    List,
    Commit,
    Failed,
    Empty,
    Branch,
    Files,
    /// The keyboard is inside the diff.
    Diff,
}

/// The view over a fixture diff, with no git and no server. `None` when the
/// fixture parsed too few files to show anything.
pub(super) fn fixture(shot: Shot) -> Option<ChangesView> {
    let diff = crate::pr_diff::parse(include_str!("tests/fixtures/changes.diff"));
    if diff.files.len() < 4 {
        return None;
    }
    let files: Vec<ChangedFile> = diff
        .files
        .into_iter()
        .map(|f| {
            let fresh = f.new_path.starts_with("tests/");
            ChangedFile::of(f, fresh)
        })
        .collect();
    let mut names: Vec<String> = files
        .iter()
        .filter(|f| f.diff.status != FileStatus::Deleted)
        .map(|f| f.path().to_string())
        .collect();
    names.extend(["Cargo.toml", "src/main.rs", "src/send.rs"].map(String::from));
    names.sort();
    let side = |files: Vec<ChangedFile>| Changes {
        top: "/work/parcel".into(),
        branch: "feature/keep-links".into(),
        files,
    };
    let mut changes = ChangesView::new("parcel".into());
    changes.open_folders.insert("src".into());
    changes.load(Box::new(Snapshot {
        uncommitted: Ok(side(match shot {
            Shot::Empty => Vec::new(),
            _ => files.clone(),
        })),
        branch: Ok(side(files)),
        files: Ok(names),
    }));
    changes.step(1);
    match shot {
        Shot::List | Shot::Empty => {}
        Shot::Commit | Shot::Failed => {
            changes.left_out.insert("README.md".into());
            changes.message = "Keep a link for a week".into();
            changes.open_line();
        }
        Shot::Branch => changes.show_tab(Tab::Branch),
        Shot::Files => changes.show_tab(Tab::Files),
        Shot::Diff => changes.in_preview = true,
    }
    if shot == Shot::Failed {
        changes.failed = Some(
            "cargo fmt --check\nDiff in src/link.rs at line 24\nthe pre-commit hook refused: run cargo fmt"
                .into(),
        );
    }
    if matches!(shot, Shot::Branch | Shot::Files) {
        changes.step(3);
    }
    Some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(shot: Shot) -> View {
        let mut view = crate::client::tests::two_pane_view();
        view.term = (30, 200);
        view.viewer.changes = Some(fixture(shot).unwrap());
        view
    }

    fn changes(view: &View) -> &ChangesView {
        view.viewer.changes.as_ref().unwrap()
    }

    fn screen(view: &mut View) -> String {
        crate::vt::frame_text(&view.compose())
    }

    async fn press(view: &mut View, bytes: &[u8]) -> Vec<Command> {
        let (mut scanner, mut carry, mut buf) = (Scanner::default(), Vec::new(), Vec::new());
        handle_stdin(view, &mut scanner, &mut carry, bytes, &mut buf)
            .await
            .unwrap();
        let end = buf.len() as u64;
        let mut sent = std::io::Cursor::new(buf);
        let mut out = Vec::new();
        while sent.position() < end {
            if let ClientMsg::Command(c) = crate::proto::read_msg_sync(&mut sent).unwrap() {
                out.push(c);
            }
        }
        out
    }

    #[tokio::test]
    async fn the_chord_opens_the_focused_worktree_and_closes_it() {
        let mut view = crate::client::tests::two_pane_view();
        let chord = [crate::keys::DEFAULT_PREFIX, b'D'];
        let sent = press(&mut view, &chord).await;
        let [Command::ChangesDir { pane, seq, .. }] = &sent[..] else {
            panic!("one question for the server, got {sent:?}");
        };
        assert_eq!(*pane, Some(view.layout.focus));
        answered(&mut view, seq + 1, Some("/other".into()), String::new());
        assert_eq!(changes(&view).dir, None, "another opening's answer drops");
        answered(&mut view, *seq, Some("/work/a".into()), String::new());
        assert!(changes(&view).want, "the named directory is read");
        press(&mut view, &chord).await;
        assert!(view.viewer.changes.is_none(), "the chord closes it");

        // A refusal is a sentence in the view, not an empty list.
        press(&mut view, &chord).await;
        let seq = changes(&view).id;
        answered(&mut view, seq, None, "the worktree is gone: /x".into());
        assert!(screen(&mut view).contains("the worktree is gone"));
    }

    #[test]
    fn the_preview_follows_the_cursor() {
        let mut view = opened(Shot::List);
        let text = screen(&mut view);
        assert!(text.contains("+    pub keep: bool,"), "{text}");
        assert!(!text.contains("A link expires after one day"), "{text}");
        keys(&mut view, b"k");
        let text = screen(&mut view);
        assert!(text.contains("A link expires after one day"), "{text}");
        assert!(!text.contains("pub keep: bool"), "{text}");
    }

    #[test]
    fn rows_line_up_a_long_line_wraps_and_the_pane_drops_its_focus_mark() {
        let mut view = opened(Shot::List);
        view.term = (24, 80);
        let text = screen(&mut view);
        for part in [
            "  [x] M README.md       +1 -0",
            "  [x] M src/link.rs     +5 -2",
            // A removed line holds its old number alone, in the old column.
            "   24    -    /// A link is live for one day.",
            // The end of a line can be the whole change.
            ".unwrap_or_default() > DAY",
        ] {
            assert!(text.contains(part), "{part} is on screen: {text}");
        }
        view.term = (24, 70);
        let text = screen(&mut view);
        let wrapped = format!("\n{}is kept.", " ".repeat(10));
        assert!(text.contains(&wrapped), "under an empty gutter: {text}");
        assert!(!view.pane_has_keys(), "the panel has the keyboard");
        view.viewer.changes.as_mut().unwrap().refocus(false);
        assert!(view.pane_has_keys());
    }

    #[test]
    fn inside_the_diff_the_keys_scroll_it_and_the_file_row_only_rests() {
        let mut view = opened(Shot::List);
        view.term = (24, 80);
        let row_style = |view: &mut View| {
            let frame = view.compose();
            let text = crate::vt::frame_text(&frame);
            let row = text.lines().position(|l| l.contains("M src/link.rs"));
            let first = row.unwrap() * frame.cols as usize;
            let cell = frame.cells.get(first).unwrap();
            (cell.fg, cell.bg, cell.flags)
        };
        assert_eq!(row_style(&mut view), cursor_style(&view.theme));
        keys(&mut view, b"\rj");
        assert_eq!(row_style(&mut view), resting_band_style(&view.theme));
        let text = screen(&mut view);
        assert!(!text.contains("(modified)"), "j scrolled: {text}");
        assert!(text.contains("esc back to the list"), "{text}");
        keys(&mut view, b"\x1b");
        assert_eq!(row_style(&mut view), cursor_style(&view.theme));

        // A wrapped row scrolls line by line, so its end is always in reach.
        let mut view = opened(Shot::Diff);
        view.term = (24, 70);
        screen(&mut view);
        keys(&mut view, b"jjjjjjjjjjj");
        let text = screen(&mut view);
        assert!(text.contains("is kept."), "{text}");
        assert!(!text.contains("or for a week"), "{text}");
        keys(&mut view, b"k");
        assert!(screen(&mut view).contains("or for a week"));
    }

    #[test]
    fn a_commit_takes_the_marked_files_and_a_refusal_keeps_the_text() {
        let mut view = opened(Shot::List);
        keys(&mut view, b" ");
        keys(&mut view, b"c");
        keys(&mut view, b"\r");
        assert!(changes(&view).commit.is_none(), "an empty message refuses");
        keys(&mut view, b"Keep links\r");
        let (message, files) = changes(&view).commit.clone().expect("one commit queued");
        let paths: Vec<&str> = files.iter().map(ChangedFile::path).collect();
        assert_eq!(message, "Keep links");
        assert_eq!(paths, ["README.md", "src/old_args.rs", "tests/expiry.rs"]);

        let id = changes(&view).id;
        let refused = || Err(ChangesError::Git("fmt failed\nrun cargo fmt".into()));
        land(&mut view, Landed::Committed(id, refused()));
        let text = screen(&mut view);
        for part in ["run cargo fmt", "Keep links", "[ ] M src/link.rs"] {
            assert!(text.contains(part), "{part} is on screen: {text}");
        }
        // Closed meanwhile: the answer is still told.
        view.viewer.changes = None;
        land(&mut view, Landed::Committed(id, refused()));
        assert!(view.notice.as_ref().unwrap().0.contains("fmt failed"));
    }

    #[test]
    fn typed_text_warns_once_before_it_is_dropped() {
        let mut view = opened(Shot::Commit);
        keys(&mut view, b"\x1b");
        assert_eq!(changes(&view).message, "Keep a link for a week");
        assert!(holds(&mut view), "a link's file may not replace it");
        keys(&mut view, b"\x1b");
        assert!(view.viewer.changes.is_some(), "the first Esc warns");
        keys(&mut view, b"\x1b");
        assert!(view.viewer.changes.is_none(), "the second closes");
    }

    #[test]
    fn a_clean_worktree_says_so_and_names_the_branch_tab() {
        let mut view = opened(Shot::Empty);
        let text = screen(&mut view);
        assert!(text.contains("Nothing uncommitted"), "{text}");
        assert!(text.contains("The Branch tab has 4 files"), "{text}");
    }

    #[tokio::test]
    async fn a_file_opened_from_the_tree_comes_back_to_its_row() {
        let mut view = opened(Shot::Files);
        let row = changes(&view).at();
        let path = keys(&mut view, b"\r").expect("a file row opens");
        assert_eq!(path, Path::new("/work/parcel/src/link.rs"));
        let loaded = file_viewer::load(path, None, Default::default());
        let mut sock = Vec::new();
        file_viewer::open(&mut view, loaded, &mut sock)
            .await
            .unwrap();
        press(&mut view, b"q").await;
        assert_eq!(changes(&view).at(), row, "the tree is back on its row");
        keys(&mut view, b"k\r");
        assert_eq!(changes(&view).tree.len(), 4, "a folder folds");
    }
}
