//! The client's one stdin reader: raw chunks to the channel the prefix layer
//! scans.

use std::io::Read;

use tokio::sync::mpsc;

/// Bytes a terminal probe (ground or image) consumed that were not its reply
/// - keystrokes typed during the exchange, a partial reply - ride the channel ahead of
/// the reader thread, in order, before stdin is touched. `try_send`, not
/// `send`: this is a sync function, so an awaited send is impossible and a
/// bare `send` future would drop unpolled - the bytes would never enter
/// the channel. The receiver is alive (the caller owns it) and the channel
/// holds at most one earlier probe's chunk, so `try_send` cannot fail.
pub(super) fn feed_prefix(tx: &mpsc::Sender<Vec<u8>>, passthrough: Vec<u8>) {
    if !passthrough.is_empty() {
        let _ = tx.try_send(passthrough);
    }
}

/// Pick the terminal's image protocol, then start the reader thread. The
/// order is the point: the protocol query reads the terminal's reply from
/// stdin, and once this thread owns stdin that reply would reach a pane.
pub(super) fn spawn(tx: mpsc::Sender<Vec<u8>>) -> Result<(), String> {
    feed_prefix(&tx, super::image_layer::detect());
    std::thread::Builder::new()
        .name("fno-mux-stdin".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 4096];
            loop {
                if super::editor::EDITOR_OWNS_TTY.load(std::sync::atomic::Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                }
                // Wait for input without consuming it, so an editor that
                // starts meanwhile finds its keys still queued.
                let mut fd = libc::pollfd {
                    fd: 0,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd, count 1.
                if unsafe { libc::poll(&mut fd, 1, 50) } <= 0 {
                    continue;
                }
                if super::editor::EDITOR_OWNS_TTY.load(std::sync::atomic::Ordering::Acquire) {
                    continue;
                }
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
        .map(|_| ())
        .map_err(|e| format!("stdin thread: {e}"))
}
