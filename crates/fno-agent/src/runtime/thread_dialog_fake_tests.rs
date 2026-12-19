use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) struct FakeThread {
    pub dir: tempfile::TempDir,
    /// Every byte any attacher typed after its handshake.
    pub typed: Arc<Mutex<Vec<u8>>>,
}

impl FakeThread {
    pub(crate) fn typed(&self) -> Vec<u8> {
        self.typed.lock().unwrap().clone()
    }
}

/// Serve `screens` one per attach, in order; the last one repeats.
pub(crate) fn serve(short: &str, screens: &[&str]) -> FakeThread {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("pty")).unwrap();
    let roster = serde_json::json!({
        "proto": 1,
        "workers": {short: {
            "sessionId": format!("{short}-0000-0000-0000-000000000000"),
            "ptySock": root.join("pty/w.sock").to_string_lossy(),
            "cwd": "/w",
        }},
    });
    std::fs::write(root.join("roster.json"), roster.to_string()).unwrap();
    let listener = UnixListener::bind(root.join("control.sock")).unwrap();
    let typed = Arc::new(Mutex::new(Vec::new()));
    let screens: Vec<String> = screens.iter().map(|s| s.replace('\n', "\r\n")).collect();
    let (seen, log) = (Arc::new(AtomicUsize::new(0)), typed.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            let screen = screens
                .get(n)
                .or(screens.last())
                .cloned()
                .unwrap_or_default();
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut hello = String::new();
                if reader.read_line(&mut hello).unwrap_or(0) == 0 {
                    return;
                }
                let _ = writer.write_all(b"{\"ok\":true}\n");
                let _ = writer.write_all(screen.as_bytes());
                let mut buf = [0u8; 64];
                while let Ok(k) = reader.read(&mut buf) {
                    if k == 0 {
                        break;
                    }
                    log.lock()
                        .unwrap()
                        .extend_from_slice(buf.get(..k).unwrap_or_default());
                }
            });
        }
    });
    FakeThread { dir, typed }
}
