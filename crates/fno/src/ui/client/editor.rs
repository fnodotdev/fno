//! Suspend the mux around `$EDITOR`: leave the alternate screen and raw
//! mode, run the editor on a file, then restore both on every path.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set while an editor owns the terminal: the stdin reader stops reading so
/// the editor gets every key.
pub(super) static EDITOR_OWNS_TTY: AtomicBool = AtomicBool::new(false);
/// Set when an editor returned: the next paint redraws every cell, because
/// the alternate screen came back blank under the compositor's cached frame.
static REPAINT: AtomicBool = AtomicBool::new(false);

/// True once after an editor returned.
pub(super) fn take_repaint() -> bool {
    REPAINT.swap(false, Ordering::AcqRel)
}

/// The editor a suspended edit opens, named so the keys table's button can
/// say what runs: `$EDITOR`, or vi when none is set (the spawn default).
pub(super) fn editor_name() -> String {
    std::env::var("EDITOR").unwrap_or_else(|_| "vi".into())
}

/// Run `$EDITOR` (default vi) on `path` with the terminal suspended. True on
/// a zero exit.
pub(super) fn edit_file_suspended(path: &Path) -> bool {
    use crossterm::{cursor, execute, terminal};
    use std::io::Write as _;
    let mut out = std::io::stdout();
    let _ = execute!(out, terminal::LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
    EDITOR_OWNS_TTY.store(true, Ordering::Release);
    let editor = editor_name();
    // A spawn failure restores the terminal too, or the client keeps
    // running cooked and unpainted.
    let ok = std::process::Command::new(&editor)
        .arg(path)
        .status()
        .is_ok_and(|status| status.success());
    // Keys the editor left unread are the editor's, not the mux's.
    // SAFETY: tcflush on fd 0 touches only the kernel input queue.
    unsafe { libc::tcflush(0, libc::TCIFLUSH) };
    EDITOR_OWNS_TTY.store(false, Ordering::Release);
    REPAINT.store(true, Ordering::Release);
    let _ = terminal::enable_raw_mode();
    let _ = execute!(out, terminal::EnterAlternateScreen, cursor::Hide);
    let _ = out.flush();
    ok
}
