//! Pane thumbnails: each image a pane's frame names (`Frame.images`, v143),
//! drawn in blank cells beside its reference.
//!
//! Where a thumbnail goes is a pure function of the frame and the spot
//! ([`place`]). Decode and encode run off the UI loop, two at a time, and the
//! loop's frame tick collects them ([`PaneImages::deadline`]). A pane draws
//! thumbnails only once its cells have held still for [`SETTLE`], so text
//! streaming into a rect retires the image at once.
//!
//! With no rect free (D3586 a), a size chip follows the reference, or the
//! reference is underlined alone, and a hover on the reference previews the
//! image over the text. A terminal with no image protocol draws half-blocks,
//! and with `NO_COLOR` set it draws the chip and never half-blocks.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::image_layer::{self, Rect, Rendered};
use super::View;
use crate::proto::{cell_flags, Cell, Color, Frame, MouseButton, MouseKind, PaneImage};

/// How long a pane's cells hold still before its thumbnails draw.
const SETTLE: Duration = Duration::from_millis(300);
/// How often the loop collects finished encodes while any run.
const POLL: Duration = Duration::from_millis(50);
const MAX_W: u16 = 32;
const MAX_H: u16 = 10;
const MIN_W: u16 = 12;
const MIN_H: u16 = 4;
/// Rows below a reference a thumbnail may reach.
const REACH: usize = 12;
const IN_FLIGHT: usize = 2;
const CACHE_BYTES: usize = 64 << 20;
/// A failed decode retries after this, at most [`TRIES`] times: the file may
/// have been half written when its path printed.
const RETRY: Duration = Duration::from_secs(2);
const TRIES: u8 = 3;

/// What one spot shows, in pane-local cells.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    Thumb(Rect),
    Chip(Rect, String),
    /// No room for either: the reference is underlined.
    Bare,
}

enum Thumb {
    Running,
    Ready(Rendered),
    Failed { at: Instant, tries: u8 },
}

type ThumbKey = (String, Rect);

/// A drawn thumbnail or chip a click opens: its pane, pane-local rect, and
/// the reference cell the click is sent to.
#[derive(Clone, Copy)]
struct Hit {
    pane: u64,
    rect: Rect,
    at: (u16, u16),
}

#[derive(Default)]
struct State {
    /// Per pane: a hash of its cells and when it last changed.
    settle: HashMap<u64, (u64, Instant)>,
    /// Per pane: what its spots show, for one settled hash and size.
    shown: HashMap<u64, (u64, (u16, u16), Vec<Shown>)>,
    cache: HashMap<ThumbKey, Thumb>,
    cache_bytes: usize,
    /// The keys the last compose drew, kept when the cache trims.
    used: HashSet<ThumbKey>,
    done: Arc<Mutex<Vec<(ThumbKey, Option<Rendered>, u8)>>>,
    running: usize,
    wake: Option<Instant>,
    hits: Vec<Hit>,
    pressed: Option<Hit>,
}

/// The client's thumbnail state. Compose reads the view through `&self`, so
/// the state sits in a `RefCell`; nothing re-enters it during a compose.
#[derive(Default)]
pub(super) struct PaneImages(RefCell<State>);

impl PaneImages {
    /// When the loop must wake to draw a settled pane or collect an encode.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0.borrow().wake
    }

    /// Where a pane mouse event goes. A press and release on one thumbnail
    /// or chip go to its reference's cell, so the server opens them as a
    /// click on the reference and the pane's app sees nothing. A drag off a
    /// pressed thumbnail is dropped (`None`). Everything else is unchanged.
    pub(super) fn route(
        &self,
        pane: u64,
        row: u16,
        col: u16,
        kind: MouseKind,
    ) -> Option<(u16, u16)> {
        let mut st = self.0.borrow_mut();
        let hit = st
            .hits
            .iter()
            .copied()
            .find(|h| h.pane == pane && covers(h.rect, row, col));
        match kind {
            MouseKind::Press(MouseButton::Left) => {
                st.pressed = hit;
                Some(hit.map_or((row, col), |h| h.at))
            }
            MouseKind::Release(MouseButton::Left) => match st.pressed.take() {
                Some(p) if p.pane == pane && covers(p.rect, row, col) => Some(p.at),
                _ => Some((row, col)),
            },
            MouseKind::Drag(MouseButton::Left) if st.pressed.is_some_and(|p| p.pane == pane) => {
                None
            }
            _ => Some((row, col)),
        }
    }
}

/// Paint every settled pane's thumbnails and chips into `cells`, after the
/// pane blit. `origin` is the content area's top-left cell and `clip` its
/// bottom-right bound.
pub(super) fn paint(
    view: &View,
    cells: &mut [Cell],
    cols: usize,
    origin: (usize, usize),
    clip: (usize, usize),
    now: Instant,
) {
    let mut st = view.pane_images.0.borrow_mut();
    st.collect(now);
    st.hits.clear();
    st.used.clear();
    st.wake = None;
    let font = image_layer::font_px();
    let chips_only = !image_layer::pixels() && no_color();
    let hover = view
        .link_hover
        .accepted
        .as_ref()
        .filter(|_| !view.menu_usurping_open());
    let mut live = Vec::new();
    for (pid, rect) in &view.layout.panes {
        let Some(frame) = view.frames.get(pid) else {
            continue;
        };
        if frame.images.is_empty() || !frame.geometry_ok() {
            continue;
        }
        live.push(*pid);
        let content = crate::pane_border::content_rect(*rect);
        let top = origin.0 + usize::from(content.y);
        let left = origin.1 + usize::from(content.x);
        let rows = usize::from(frame.rows.min(content.rows)).min(clip.0.saturating_sub(top));
        let width = usize::from(frame.cols.min(content.cols)).min(clip.1.saturating_sub(left));
        if rows == 0 || width == 0 {
            continue;
        }
        let dims = (rows as u16, width as u16);
        let hash = cells_hash(frame);
        let seen = st.settle.get(pid).copied();
        let since = match seen {
            Some((seen, since)) if seen == hash => since,
            _ => {
                st.settle.insert(*pid, (hash, now));
                now
            }
        };
        if now < since + SETTLE {
            st.wake_at(since + SETTLE);
            continue;
        }
        let fresh = st
            .shown
            .get(pid)
            .is_none_or(|(h, d, _)| (*h, *d) != (hash, dims));
        if fresh {
            let shown = show_all(frame, dims, font, chips_only);
            st.shown.insert(*pid, (hash, dims, shown));
        }
        let shown = st
            .shown
            .get(pid)
            .map(|(_, _, s)| s.clone())
            .unwrap_or_default();
        let pane = PaneAt {
            pane: *pid,
            top,
            left,
            dims,
        };
        // A reference with no thumbnail previews while the pointer rests on it.
        let span = hover
            .filter(|(p, _)| p == pid)
            .map(|(_, span)| span.as_slice());
        let preview = (!chips_only).then_some(font).zip(span);
        st.paint_spots(&pane, frame, shown, preview, (&mut *cells, cols), now);
    }
    st.settle.retain(|pane, _| live.contains(pane));
    st.shown.retain(|pane, _| live.contains(pane));
    if st.running > 0 {
        st.wake_at(now + POLL);
    }
}

/// Where one pane's cells sit on the terminal.
struct PaneAt {
    pane: u64,
    top: usize,
    left: usize,
    dims: (u16, u16),
}

impl PaneAt {
    fn term(&self, r: Rect) -> Rect {
        Rect {
            row: (self.top + usize::from(r.row)) as u16,
            col: (self.left + usize::from(r.col)) as u16,
            ..r
        }
    }
}

impl State {
    /// One pane's spots: thumbnails, chips, underlines, and the preview of a
    /// hovered reference (`preview`: the font size and the hovered span).
    fn paint_spots(
        &mut self,
        at: &PaneAt,
        frame: &Frame,
        shown: Vec<Shown>,
        preview: Option<((u16, u16), &[(u16, u16)])>,
        (cells, cols): (&mut [Cell], usize),
        now: Instant,
    ) {
        for (spot, how) in frame.images.iter().zip(shown) {
            let cell = (spot.row, spot.col);
            let thumb = matches!(how, Shown::Thumb(_));
            match how {
                Shown::Thumb(r) => {
                    self.draw(spot, at.term(r), cells, cols, now);
                    self.hits.push(Hit {
                        pane: at.pane,
                        rect: r,
                        at: cell,
                    });
                }
                Shown::Chip(r, text) => {
                    write_chip(&text, at.term(r), cells, cols);
                    self.hits.push(Hit {
                        pane: at.pane,
                        rect: r,
                        at: cell,
                    });
                }
                Shown::Bare => underline(spot, at.dims, |r, c| {
                    if let Some(cell) = cells.get_mut((at.top + r) * cols + at.left + c) {
                        cell.flags |= cell_flags::UNDERLINE;
                    }
                }),
            }
            let Some((font, span)) = preview.filter(|(_, span)| !thumb && span.contains(&cell))
            else {
                continue;
            };
            if let Some(r) = preview_rect(spot, at.dims, font) {
                self.draw(spot, at.term(r), cells, cols, now);
                self.hits.push(Hit {
                    pane: at.pane,
                    rect: r,
                    at: cell,
                });
            }
        }
    }

    fn wake_at(&mut self, at: Instant) {
        self.wake = Some(self.wake.map_or(at, |w| w.min(at)));
    }

    /// Paint the encoded thumbnail, or start its encode.
    fn draw(
        &mut self,
        spot: &PaneImage,
        rect: Rect,
        cells: &mut [Cell],
        cols: usize,
        now: Instant,
    ) {
        let key = (spot.key.clone(), rect);
        self.used.insert(key.clone());
        let failed = match self.cache.get(&key) {
            Some(Thumb::Ready(rendered)) => return image_layer::paint(rendered, rect, cells, cols),
            Some(Thumb::Running) => return,
            Some(Thumb::Failed { at, tries }) => Some((*at, *tries)),
            None => None,
        };
        let tries = match failed {
            Some((_, tries)) if tries >= TRIES => return,
            Some((at, _)) if now < at + RETRY => return self.wake_at(at + RETRY),
            Some((_, tries)) => tries,
            None => 0,
        };
        // At the cap, a free slot starts it on the next poll.
        if self.running < IN_FLIGHT {
            self.start(key, spot.path.clone(), tries + 1);
        }
    }

    fn start(&mut self, key: ThumbKey, path: String, tries: u8) {
        self.cache.insert(key.clone(), Thumb::Running);
        self.running += 1;
        let done = self.done.clone();
        std::thread::spawn(move || {
            let rect = key.1;
            let rendered = super::file_viewer::decode_image(Path::new(&path))
                .and_then(|img| image_layer::render(&img, rect));
            done.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push((key, rendered, tries));
        });
    }

    /// Keep the encodes that finished, and trim the cache past its budget.
    fn collect(&mut self, now: Instant) {
        let finished = std::mem::take(
            &mut *self
                .done
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for (key, rendered, tries) in finished {
            self.running = self.running.saturating_sub(1);
            let thumb = match rendered {
                Some(r) => {
                    self.cache_bytes += rendered_bytes(&r);
                    Thumb::Ready(r)
                }
                None => Thumb::Failed { at: now, tries },
            };
            self.cache.insert(key, thumb);
        }
        if self.cache_bytes > CACHE_BYTES {
            let used = &self.used;
            self.cache
                .retain(|key, thumb| matches!(thumb, Thumb::Running) || used.contains(key));
            self.cache_bytes = self
                .cache
                .values()
                .map(|thumb| match thumb {
                    Thumb::Ready(r) => rendered_bytes(r),
                    _ => 0,
                })
                .sum();
        }
    }
}

fn rendered_bytes(r: &Rendered) -> usize {
    match r {
        Rendered::Escape { bytes, .. } => bytes.len(),
        Rendered::Cells(buf) => buf.content.len() * 32,
    }
}

fn no_color() -> bool {
    static SET: OnceLock<bool> = OnceLock::new();
    *SET.get_or_init(|| std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()))
}

fn covers(r: Rect, row: u16, col: u16) -> bool {
    (r.row..r.row + r.h).contains(&row) && (r.col..r.col + r.w).contains(&col)
}

/// Glyphs, styles and the cursor: anything that moves a free cell.
fn cells_hash(frame: &Frame) -> u64 {
    let mut h = DefaultHasher::new();
    for cell in &frame.cells {
        (cell.c, cell.flags, cell.bg == Color::Default).hash(&mut h);
    }
    (frame.cursor_row, frame.cursor_col, frame.cursor_visible).hash(&mut h);
    // A spot can change under unchanged text: a file written after it printed.
    for s in &frame.images {
        (
            s.row, s.col, s.end_row, s.end_col, s.width, s.height, &s.key,
        )
            .hash(&mut h);
    }
    h.finish()
}

/// Where each of the frame's spots shows, in order: earlier spots take their
/// cells first.
fn show_all(frame: &Frame, dims: (u16, u16), font: (u16, u16), chips_only: bool) -> Vec<Shown> {
    let mut taken: Vec<Rect> = Vec::new();
    let mut out = Vec::new();
    for spot in &frame.images {
        let room = Room::new(frame, dims, &taken);
        let shown = match (!chips_only).then(|| place(&room, spot, font)).flatten() {
            Some(rect) => Shown::Thumb(rect),
            None => chip(&room, spot),
        };
        match &shown {
            Shown::Thumb(r) | Shown::Chip(r, _) => taken.push(*r),
            Shown::Bare => {}
        }
        out.push(shown);
    }
    out
}

/// The free cells of a pane: blank, default background, unstyled, not the
/// cursor, and not taken by another thumbnail. `run` counts the free cells
/// from each cell rightward.
struct Room {
    rows: usize,
    cols: usize,
    run: Vec<u16>,
}

impl Room {
    fn new(frame: &Frame, dims: (u16, u16), taken: &[Rect]) -> Self {
        let (rows, cols) = (usize::from(dims.0), usize::from(dims.1));
        let fcols = usize::from(frame.cols);
        let cursor = (usize::from(frame.cursor_row), usize::from(frame.cursor_col));
        let free = |r: usize, c: usize| {
            frame.cells.get(r * fcols + c).is_some_and(|cell| {
                matches!(cell.c, ' ' | '\0') && cell.bg == Color::Default && cell.flags == 0
            }) && !(frame.cursor_visible && (r, c) == cursor)
                && !taken.iter().any(|t| covers(*t, r as u16, c as u16))
        };
        let mut run = vec![0u16; rows * cols];
        for (r, row) in run.chunks_mut(cols.max(1)).enumerate() {
            let mut next = 0;
            for (c, cell) in row.iter_mut().enumerate().rev() {
                next = if free(r, c) { next + 1 } else { 0 };
                *cell = next;
            }
        }
        Room { rows, cols, run }
    }

    fn fits(&self, top: usize, left: usize, w: usize, h: usize) -> bool {
        top + h <= self.rows
            && left + w <= self.cols
            && (top..top + h).all(|r| {
                let run = self.run.get(r * self.cols + left).copied().unwrap_or(0);
                usize::from(run) >= w
            })
    }
}

/// The cells an image of `px` fills at most, keeping its aspect.
fn fit(px: (u32, u32), font: (u16, u16)) -> (u16, u16) {
    let cw = f64::from(px.0) / f64::from(font.0.max(1));
    let ch = f64::from(px.1) / f64::from(font.1.max(1));
    if cw <= 0.0 || ch <= 0.0 {
        return (MIN_W, MIN_H);
    }
    let scale = (f64::from(MAX_W) / cw).min(f64::from(MAX_H) / ch);
    let w = (cw * scale).round().clamp(1.0, f64::from(MAX_W)) as u16;
    let h = (ch * scale).round().clamp(1.0, f64::from(MAX_H)) as u16;
    (w, h)
}

/// The rect sizes to try, largest first, each at least 12x4 and at most
/// 32x10. The image fits inside each, so a thin one letterboxes.
fn sizes(spot: &PaneImage, font: (u16, u16)) -> Vec<(usize, usize)> {
    let (w, h) = fit((spot.width, spot.height), font);
    let mut out: Vec<(usize, usize)> = Vec::new();
    for hh in (MIN_H..=h.max(MIN_H)).rev() {
        let ww = (f64::from(hh) * f64::from(w) / f64::from(h.max(1)))
            .round()
            .clamp(f64::from(MIN_W), f64::from(MAX_W)) as usize;
        let size = (ww, usize::from(hh));
        if out.last() != Some(&size) {
            out.push(size);
        }
    }
    out
}

/// A free rect for the spot's thumbnail: below the reference within
/// [`REACH`] rows, else to its right, largest size first.
fn place(room: &Room, spot: &PaneImage, font: (u16, u16)) -> Option<Rect> {
    let (row, col) = (usize::from(spot.row), usize::from(spot.col));
    let (end_row, end_col) = (usize::from(spot.end_row), usize::from(spot.end_col));
    let rect = |top: usize, left: usize, w: usize, h: usize| Rect {
        row: top as u16,
        col: left as u16,
        w: w as u16,
        h: h as u16,
    };
    for (w, h) in sizes(spot, font) {
        if w > room.cols || h > room.rows {
            continue;
        }
        let last_left = room.cols - w;
        let lefts = (col.min(last_left + 1)..=last_left).chain((0..col.min(last_left + 1)).rev());
        let below_end = room.rows.min(end_row + 1 + REACH);
        for top in end_row + 1..=below_end.saturating_sub(h) {
            for left in lefts.clone() {
                if room.fits(top, left, w, h) {
                    return Some(rect(top, left, w, h));
                }
            }
        }
        let right_end = room.rows.min(row + REACH);
        for top in row..=right_end.saturating_sub(h) {
            for left in end_col + 2..=last_left {
                if room.fits(top, left, w, h) {
                    return Some(rect(top, left, w, h));
                }
            }
        }
    }
    None
}

/// The size chip after the reference, else under it, else nothing.
fn chip(room: &Room, spot: &PaneImage) -> Shown {
    let size = format!("{}x{}", spot.width, spot.height);
    let (end_row, end_col) = (usize::from(spot.end_row), usize::from(spot.end_col));
    for text in [format!("[image {size}]"), format!("[{size}]")] {
        let w = text.chars().count();
        let spots = [(end_row, end_col + 2), (end_row + 1, usize::from(spot.col))];
        if let Some(&(top, left)) = spots.iter().find(|(t, l)| room.fits(*t, *l, w, 1)) {
            let rect = Rect {
                row: top as u16,
                col: left as u16,
                w: w as u16,
                h: 1,
            };
            return Shown::Chip(rect, text);
        }
    }
    Shown::Bare
}

fn write_chip(text: &str, rect: Rect, cells: &mut [Cell], cols: usize) {
    for (i, c) in text.chars().enumerate() {
        let at = usize::from(rect.row) * cols + usize::from(rect.col) + i;
        if let Some(cell) = cells.get_mut(at) {
            *cell = Cell {
                c,
                flags: cell_flags::DIM,
                ..Cell::default()
            };
        }
    }
}

/// Each pane-local cell of the reference, in reading order.
fn underline(spot: &PaneImage, dims: (u16, u16), mut mark: impl FnMut(usize, usize)) {
    let width = usize::from(dims.1);
    let (row, col) = (usize::from(spot.row), usize::from(spot.col));
    let (end_row, end_col) = (usize::from(spot.end_row), usize::from(spot.end_col));
    for r in row..=end_row.min(usize::from(dims.0).saturating_sub(1)) {
        let from = if r == row { col } else { 0 };
        let to = if r == end_row { end_col + 1 } else { width };
        for c in from..to.min(width) {
            mark(r, c);
        }
    }
}

/// The hover preview's rect: the fitted size over the pane's text, under the
/// reference when it fits, else above it.
fn preview_rect(spot: &PaneImage, dims: (u16, u16), font: (u16, u16)) -> Option<Rect> {
    let (w, h) = fit((spot.width, spot.height), font);
    let (w, h) = (w.min(dims.1), h.min(dims.0));
    if w == 0 || h == 0 {
        return None;
    }
    let below = spot.end_row + 1;
    let row = if below + h <= dims.0 {
        below
    } else {
        spot.row.saturating_sub(h)
    };
    let col = spot.col.min(dims.1 - w);
    Some(Rect { row, col, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(lines: &[&str], cols: u16) -> Frame {
        let mut cells = Vec::new();
        for line in lines {
            let mut chars: Vec<char> = line.chars().collect();
            chars.resize(usize::from(cols), ' ');
            cells.extend(chars.into_iter().map(|c| Cell {
                c,
                ..Cell::default()
            }));
        }
        Frame {
            rows: lines.len() as u16,
            cols,
            cells,
            ..Frame::default()
        }
    }

    fn spot(row: u16, col: u16, len: u16, px: (u32, u32)) -> PaneImage {
        PaneImage {
            row,
            col,
            end_row: row,
            end_col: col + len - 1,
            width: px.0,
            height: px.1,
            path: "/tmp/shot.png".into(),
            key: "k".into(),
            pasted: None,
        }
    }

    /// One table over placement: a thumbnail goes below its reference, then
    /// to its right, never over text, the cursor or another thumbnail, and
    /// a pane with no room gets the size chip, else the underline alone.
    #[test]
    fn thumbnails_take_free_cells_and_the_chip_takes_the_rest() {
        let font = (10, 20);
        let wide = (1280, 800);
        let mut lines = vec!["see shot.png"];
        lines.extend([""; 11]);
        let open = frame(&lines, 60);
        let room = Room::new(&open, (12, 60), &[]);
        let below = place(&room, &spot(0, 4, 8, wide), font).expect("room below");
        assert_eq!((below.row, below.col), (1, 4), "{below:?}");
        assert!(below.w <= MAX_W && below.h <= MAX_H && below.w >= MIN_W && below.h >= MIN_H);

        let mut busy: Vec<String> = vec!["see shot.png".into()];
        busy.extend((0..11).map(|_| "x".repeat(30)));
        let busy_refs: Vec<&str> = busy.iter().map(String::as_str).collect();
        let text = frame(&busy_refs, 60);
        let room = Room::new(&text, (12, 60), &[]);
        let right = place(&room, &spot(0, 4, 8, wide), font).expect("room right");
        assert!(right.col >= 30, "never over text: {right:?}");

        let mut cursor = open.clone();
        (cursor.cursor_row, cursor.cursor_col, cursor.cursor_visible) = (2, 6, true);
        let room = Room::new(&cursor, (12, 60), &[]);
        let dodged = place(&room, &spot(0, 4, 8, wide), font).expect("room past the cursor");
        assert!(!covers(dodged, 2, 6), "never over the cursor: {dodged:?}");

        let two = Frame {
            images: vec![spot(0, 4, 8, wide), spot(0, 4, 8, wide)],
            ..open.clone()
        };
        let shown = show_all(&two, (12, 60), font, false);
        let [Shown::Thumb(a), Shown::Thumb(b)] = shown.as_slice() else {
            panic!("both fit: {shown:?}");
        };
        assert!(
            (0..a.h).all(|r| (0..a.w).all(|c| !covers(*b, a.row + r, a.col + c))),
            "{a:?} {b:?}"
        );

        let cramped = Frame {
            images: vec![spot(0, 4, 8, wide)],
            ..frame(&["see shot.png", "y"], 30)
        };
        let shown = show_all(&cramped, (2, 30), font, false);
        assert!(
            matches!(shown.as_slice(), [Shown::Chip(r, t)] if t == "[image 1280x800]" && (r.row, r.col) == (0, 13)),
            "{shown:?}"
        );
        let shown = show_all(&cramped, (2, 30), font, true);
        assert!(
            matches!(shown.as_slice(), [Shown::Chip(..)]),
            "NO_COLOR draws the chip"
        );
        let full = Frame {
            images: vec![spot(0, 0, 12, wide)],
            ..frame(&["see shot.png ok", "yyyyyyyyyyyyyyy"], 15)
        };
        assert_eq!(show_all(&full, (2, 15), font, false), vec![Shown::Bare]);
    }
}
