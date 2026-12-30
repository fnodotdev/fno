//! Terminal graphics for the viewer, the question page and pane thumbnails:
//! the protocol this terminal speaks, an image encoded for one rect, and the
//! placements a frame carries.
//!
//! A `proto::Cell` holds one char, and kitty needs a placeholder plus
//! combining marks in every cell while iTerm2 and sixel put kilobytes in one.
//! So those three ride a layer: a painter fills its rect with [`HOLE`] cells
//! and stages a [`Placement`], and the compositor writes the bytes after the
//! cell diff. Half-blocks are plain cells and go straight into the frame.

use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crossterm::{cursor, queue, style};
use image::DynamicImage;
use ratatui_core::buffer::{Buffer, CellDiffOption};
use ratatui_core::layout::{Rect as RtRect, Size};
use ratatui_core::style::Color as RtColor;
use ratatui_core::widgets::Widget;
use ratatui_image::picker::cap_parser::Parser;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::{Image, Resize};

use crate::proto::{Cell, Color};

/// A cell the viewer reserves for an escape-protocol image. U+FDD0 is a
/// Unicode noncharacter, so pane text never holds it, and the compositor
/// prints it as a space: it never reaches the terminal.
pub(super) const HOLE: Cell = Cell {
    c: '\u{FDD0}',
    fg: Color::Default,
    bg: Color::Default,
    flags: 0,
};

/// The kitty delete for every placement and its data, for an image whose id
/// the bytes do not show.
const KITTY_DELETE_ALL: &[u8] = b"\x1b_Ga=d,d=A,q=2\x1b\\";

/// The kitty delete for the image `bytes` transmit, and whether it deletes
/// every image because the id is unreadable.
pub(super) fn kitty_delete(bytes: &[u8]) -> (Vec<u8>, bool) {
    match kitty_id(bytes) {
        Some(id) => (
            format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").into_bytes(),
            false,
        ),
        None => (KITTY_DELETE_ALL.to_vec(), true),
    }
}

/// The image id ratatui-image's transmit names: `_Gq=2,i=<id>,a=T`.
fn kitty_id(bytes: &[u8]) -> Option<u32> {
    let tag = b"_Gq=2,i=";
    let at = bytes.windows(tag.len()).position(|w| w == tag)? + tag.len();
    let digits = bytes.get(at..)?.iter().take_while(|b| b.is_ascii_digit());
    let text: String = digits.map(|b| char::from(*b)).collect();
    text.parse().ok()
}

static PICKER: OnceLock<Picker> = OnceLock::new();

/// Set once any compose in this process painted an image. The snapshot
/// stamps its png with it.
static PAINTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once this process painted an image.
pub(super) fn painted() -> bool {
    PAINTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Terminal cells: top-left corner and size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Rect {
    pub row: u16,
    pub col: u16,
    pub w: u16,
    pub h: u16,
}

/// One image encoded for one rect.
pub(super) enum Rendered {
    /// Half-blocks: plain cells for the frame.
    Cells(Buffer),
    /// Kitty, iTerm2 or sixel: bytes positioned for the rect.
    Escape { bytes: Arc<[u8]>, kitty: bool },
}

/// One escape-protocol image a frame shows.
#[derive(Clone, Debug)]
pub(super) struct Placement {
    pub rect: Rect,
    pub bytes: Arc<[u8]>,
    pub kitty: bool,
}

impl Placement {
    /// The same encoded image at the same rect: already on the terminal.
    pub(super) fn same(&self, other: &Placement) -> bool {
        self.rect == other.rect && Arc::ptr_eq(&self.bytes, &other.bytes)
    }
}

thread_local! {
    /// What the current compose placed. `View::compose` clears it first and
    /// the painters fill it, and `Compositor::draw` takes it in the same
    /// expression, with no await between, so all run on one thread.
    static STAGED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
}

/// Pick the protocol once, for this process's terminal. It must run before
/// anything reads stdin: the terminal's reply would otherwise reach a pane.
/// Returns the bytes typed during the probe, for the input channel.
pub(super) fn detect() -> Vec<u8> {
    // Forces kitty, iterm2, sixel or halfblocks. Any but halfblocks still
    // queries, for the font size.
    let forced = std::env::var("FNO_MUX_IMAGE_PROTOCOL").ok();
    let mut typed = Vec::new();
    PICKER.get_or_init(|| pick(forced.as_deref(), &mut typed));
    typed
}

fn pick(forced: Option<&str>, typed: &mut Vec<u8>) -> Picker {
    let forced = forced.and_then(protocol_named);
    if forced == Some(ProtocolType::Halfblocks)
        || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
    {
        return Picker::halfblocks();
    }
    // The crate's query must only run against a terminal that answers: on a
    // timeout its thread stays blocked on stdin, eats the next input, then
    // restores cooked mode over our raw one. So ask first, on this thread.
    let mut picker = if answers_status(typed) {
        Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks())
    } else {
        Picker::halfblocks()
    };
    if let Some(p) = forced {
        picker.set_protocol_type(p);
    }
    picker
}

/// The crate query's own bound.
const STATUS_WAIT: Duration = Duration::from_secs(2);

/// Send the status query the crate's query ends on, wrapped for tmux the same
/// way, and wait for the reply without leaving a reader behind. Every byte
/// read that is not the reply lands in `typed`.
fn answers_status(typed: &mut Vec<u8>) -> bool {
    // An unterminated line already queued wedges the macOS line discipline on
    // the switch out of canonical mode, so leave it untouched.
    let mut pending: libc::c_int = 0;
    // SAFETY: FIONREAD writes one c_int.
    if unsafe { libc::ioctl(0, libc::FIONREAD, &mut pending) } == 0 && pending > 0 {
        return false;
    }
    // SAFETY: an all-zero termios is a valid out-parameter.
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: fd 0 and a valid termios pointer.
    if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
        return false;
    }
    let mut raw = saved;
    raw.c_lflag &= !(libc::ICANON | libc::ECHO);
    // Enter stays CR, as the client's raw mode delivers it.
    raw.c_iflag &= !libc::ICRNL;
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    // SAFETY: as above.
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } != 0 {
        return false;
    }
    let answered = read_status_reply(typed);
    // SAFETY: as above.
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &saved) };
    answered
}

fn read_status_reply(typed: &mut Vec<u8>) -> bool {
    let is_tmux = std::env::var("TERM").is_ok_and(|t| t.starts_with("tmux"))
        || std::env::var("TERM_PROGRAM").is_ok_and(|t| t == "tmux");
    if is_tmux {
        // The crate turns this on before its query; without it tmux drops
        // the wrapped bytes.
        std::process::Command::new("tmux")
            .args(["set", "-p", "allow-passthrough", "on"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok();
    }
    let (start, escape, end) = Parser::tmux_start_escape_end(is_tmux);
    let mut out = std::io::stdout();
    if write!(out, "{start}{escape}[5n{end}")
        .and_then(|()| out.flush())
        .is_err()
    {
        return false;
    }
    let deadline = Instant::now() + STATUS_WAIT;
    let mut buf = [0u8; 256];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let mut fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, count 1.
        let ready = unsafe { libc::poll(&mut fd, 1, left.as_millis().max(1) as libc::c_int) };
        if ready <= 0 {
            // A timeout or an interrupted poll: the deadline decides.
            continue;
        }
        // SAFETY: the pointer and length are `buf`'s. Read the fd directly:
        // std's buffered stdin could hold bytes the reader thread never sees.
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            return false;
        }
        typed.extend(buf.iter().take(n as usize));
        if take_status_reply(typed) {
            return true;
        }
    }
}

/// Cut the first device status reply (`ESC [ 0 n`) out of `bytes`.
fn take_status_reply(bytes: &mut Vec<u8>) -> bool {
    const REPLY: &[u8] = b"\x1b[0n";
    let Some(at) = bytes.windows(REPLY.len()).position(|w| w == REPLY) else {
        return false;
    };
    bytes.drain(at..at + REPLY.len());
    true
}

fn protocol_named(name: &str) -> Option<ProtocolType> {
    match name.trim().to_ascii_lowercase().as_str() {
        "kitty" => Some(ProtocolType::Kitty),
        "iterm2" => Some(ProtocolType::Iterm2),
        "sixel" => Some(ProtocolType::Sixel),
        "halfblocks" => Some(ProtocolType::Halfblocks),
        _ => None,
    }
}

/// The picked protocol; half-blocks where nothing was detected (tests, the
/// snapshot renderer).
fn picker() -> &'static Picker {
    static FALLBACK: OnceLock<Picker> = OnceLock::new();
    PICKER
        .get()
        .unwrap_or_else(|| FALLBACK.get_or_init(Picker::halfblocks))
}

/// Encode `img` to fit `rect`. `None` when the rect is empty or the encoder
/// refuses the image.
pub(super) fn render(img: &DynamicImage, rect: Rect) -> Option<Rendered> {
    render_with(picker(), img, rect)
}

/// Whether images draw as pixels, not half-block cells.
pub(super) fn pixels() -> bool {
    picker().protocol_type() != ProtocolType::Halfblocks
}

/// The terminal's cell size in device pixels, so a PDF page renders at the
/// panel's pixel size. The fallback picker (tests, snapshot renderer) reads
/// 10x20.
pub(super) fn font_px() -> (u16, u16) {
    let fs = picker().font_size();
    (fs.width, fs.height)
}

fn render_with(picker: &Picker, img: &DynamicImage, rect: Rect) -> Option<Rendered> {
    if rect.w == 0 || rect.h == 0 {
        return None;
    }
    let proto = picker
        .new_protocol(img.clone(), Size::new(rect.w, rect.h), Resize::Fit(None))
        .ok()?;
    let area = RtRect::new(0, 0, rect.w, rect.h);
    let mut buf = Buffer::empty(area);
    Image::new(&proto).render(area, &mut buf);
    Some(match picker.protocol_type() {
        ProtocolType::Halfblocks => Rendered::Cells(buf),
        p => Rendered::Escape {
            bytes: serialize(&buf, rect).into(),
            kitty: p == ProtocolType::Kitty,
        },
    })
}

/// The buffer as terminal bytes at `rect`. Skipped cells (under an iTerm2 or
/// sixel image) and blank cells print nothing: the compositor blanks the rect
/// before it writes these.
fn serialize(buf: &Buffer, rect: Rect) -> Vec<u8> {
    let mut out = Vec::new();
    let w = usize::from(buf.area.width.max(1));
    for (y, row) in buf.content.chunks(w).enumerate() {
        let mut moved = false;
        for (x, cell) in row.iter().enumerate() {
            let blank = cell.symbol() == " " && cell.fg == RtColor::Reset;
            if matches!(cell.diff_option, CellDiffOption::Skip) || blank {
                moved = false;
                continue;
            }
            if !moved {
                let _ = queue!(
                    out,
                    cursor::MoveTo(rect.col + x as u16, rect.row + y as u16)
                );
                moved = true;
            }
            let fg = match cell.fg {
                RtColor::Rgb(r, g, b) => style::Color::Rgb { r, g, b },
                _ => style::Color::Reset,
            };
            let _ = queue!(out, style::SetForegroundColor(fg));
            out.extend_from_slice(cell.symbol().as_bytes());
        }
    }
    let _ = queue!(out, style::SetAttribute(style::Attribute::Reset));
    out
}

/// Paint a rendered image into the frame at `rect`: half-blocks as cells, an
/// escape protocol as [`HOLE`] cells plus the staged placement.
pub(super) fn paint(r: &Rendered, rect: Rect, cells: &mut [Cell], cols: usize) {
    PAINTED.store(true, std::sync::atomic::Ordering::Relaxed);
    match r {
        Rendered::Cells(buf) => crate::ratatui_blit::blit_area(
            buf,
            usize::from(rect.row),
            usize::from(rect.col),
            cells,
            cols,
        ),
        Rendered::Escape { bytes, kitty } => {
            let (r0, c0) = (usize::from(rect.row), usize::from(rect.col));
            for y in r0..r0 + usize::from(rect.h) {
                for x in c0..(c0 + usize::from(rect.w)).min(cols) {
                    if let Some(cell) = cells.get_mut(y * cols + x) {
                        *cell = HOLE;
                    }
                }
            }
            STAGED.with(|s| {
                s.borrow_mut().push(Placement {
                    rect,
                    bytes: bytes.clone(),
                    kitty: *kitty,
                })
            });
        }
    }
}

/// Forget the last compose's placements. Every compose calls it first, so a
/// closed painter stages nothing.
pub(super) fn clear() {
    STAGED.with(|s| s.borrow_mut().clear());
}

/// The placements the last compose staged, once.
pub(super) fn take() -> Vec<Placement> {
    STAGED.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 40x40: four by two cells at the default font size, inside `RECT`.
    fn png() -> DynamicImage {
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            40,
            image::Rgba([200, 30, 30, 255]),
        ))
    }

    fn forced(p: ProtocolType) -> Picker {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(p);
        picker
    }

    const RECT: Rect = Rect {
        row: 3,
        col: 5,
        w: 8,
        h: 4,
    };

    #[test]
    fn only_the_status_reply_leaves_the_typed_bytes() {
        let mut bytes = b"a\x1b[0nb\r".to_vec();
        assert!(take_status_reply(&mut bytes));
        assert_eq!(bytes, b"ab\r");
        let mut typed = b"\x1b[A".to_vec();
        assert!(!take_status_reply(&mut typed));
        assert_eq!(typed, b"\x1b[A");
    }

    #[test]
    fn escape_protocols_render_bytes_positioned_at_the_rect() {
        let escape = |p| match render_with(&forced(p), &png(), RECT) {
            Some(Rendered::Escape { bytes, kitty }) => {
                (String::from_utf8_lossy(&bytes).into_owned(), kitty)
            }
            _ => panic!("{p:?} should render escape bytes"),
        };
        let (kitty, is_kitty) = escape(ProtocolType::Kitty);
        assert!(is_kitty);
        let (delete, all) = kitty_delete(kitty.as_bytes());
        let id = kitty_id(kitty.as_bytes()).expect("the transmit names its id");
        assert!(!all, "one image goes by its own id");
        assert_eq!(
            delete,
            format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").into_bytes()
        );
        assert!(
            kitty.contains("\x1b_G") && kitty.contains("U=1"),
            "{kitty:?}"
        );
        assert!(
            kitty.contains("\x1b[4;6H"),
            "bytes start at the rect: {kitty:?}"
        );
        let (iterm, is_kitty) = escape(ProtocolType::Iterm2);
        assert!(!is_kitty);
        assert!(iterm.contains("\x1b]1337;File="), "{iterm:?}");
        let empty = Rect { w: 0, ..RECT };
        assert!(render_with(&forced(ProtocolType::Kitty), &png(), empty).is_none());
    }
}
