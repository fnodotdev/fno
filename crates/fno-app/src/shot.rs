//! The offscreen shot mode: one demo frame, one png, no visible window.
use std::ffi::{c_char, c_void, CStr, CString};
use std::time::Duration;

use gpui::{point, px, size, App, Bounds, WindowBounds, WindowOptions};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSPoint, NSRect};

use crate::{MainView, ShotOptions};

/// The pinned palette spellings: the footnote twins. `paper` paints light
/// (bg 0xf7f7f7) and `superscript` is its dark twin; a wrong mapping is a
/// look defect, not a crash, so CI shots catch it.
const THEME_DARK: &str = "footnote-superscript";
const THEME_LIGHT: &str = "footnote-paper";

/// The shot window's frame in points, set once from the options.
static SHOT_SIZE: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();

fn shot_size() -> (f32, f32) {
    // The default window's size, so a shot shows what a user sees at launch.
    *SHOT_SIZE.get_or_init(|| (1360.0, 840.0))
}

/// How long the shot waits for the board feeds to settle. The questions
/// read alone may take its own 30 s timeout on a busy machine, so the
/// budget sits above it: a frame is never captured while a section still
/// reads "reading…".
const SETTLE_BUDGET: Duration = Duration::from_secs(45);
/// The demo repo's branch name. Long on purpose: the session panel's
/// environment card reads the pane repo's real branch, so an overlong name
/// is what makes the baseline shot show a card line clipped without an
/// ellipsis. demo_seat pins the same name into the header.
pub(super) const DEMO_BRANCH: &str = "feat/session-panel-overlong-branch-name-clip-demo";

/// The poll cadence while the feeds settle.
const SETTLE_POLL: Duration = Duration::from_millis(150);

/// How long the pre-warm waits for the demo world's first layout before
/// it gives up.
const PREWARM: Duration = Duration::from_secs(5);

/// How long the capture phase waits for the window server to list the
/// shot window at full alpha.
const RAISE_BUDGET: Duration = Duration::from_millis(400);

/// The poll cadence while the raise lands.
const RAISE_POLL: Duration = Duration::from_millis(16);

/// How long frames present at full alpha before the capture. The tile's
/// color precision re-arms on a present.
const RAISE_SETTLE: Duration = Duration::from_millis(50);

/// The overlay the shot opens. A front older than `--ui mail` cannot name that
/// state, so a file name that starts with `mail` picks it too.
fn picked_ui(named: Option<crate::UiShot>, out: &std::path::Path) -> Option<crate::UiShot> {
    let mail = out
        .file_stem()
        .is_some_and(|stem| stem.to_string_lossy().starts_with("mail"));
    named.or(mail.then_some(crate::UiShot::Mail))
}

pub fn run(opts: ShotOptions) -> i32 {
    let hold = opts.hold;
    SHOT_SIZE.get_or_init(|| opts.size);
    let (hq, agents) = (opts.hq, opts.agents);
    // The PR-row demo stamp: the shot frames paint one agent row's PR
    // tokens and can open its sheet without a world that has PR rows.
    crate::pr_sheet::enable_demo();
    // The pin resolves before the theme pin chdirs: the newest lookup
    // reads the cwd's project slug, and the pin dir would slug one dir
    // off the world's seed.
    let pinned = opts.chat.as_deref().and_then(crate::chat::resolve_key);
    let (Some(session), Some(_pin)) = (shot_session(&opts), theme_pin(&opts.theme)) else {
        return 2;
    };
    let mode = opts.mode.unwrap_or(MainView::Orchestration);
    let mods_state = (mode == MainView::Mods).then(|| {
        opts.out
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let find = opts.find;
    let out = opts.out.clone();
    let family = opts.font.clone();
    let font_size = opts.font_size;
    let first_run = opts.first_run;
    let empty_chat = opts.empty_chat || first_run == Some(crate::FirstRunShot::KeyCard);
    let cmd = opts.cmd;
    let tap = opts.tap;
    let keys = opts.keys.clone();
    let ui = picked_ui(opts.ui, &out);
    let sheet = opts.sheet;
    let draft = opts.draft.clone();
    let harness = opts.harness.clone();
    let diff = opts.diff;
    let mail = opts.mail;
    // Pre-warm before gpui starts: connect and drain to the world's
    // first layout on plain sockets, so the one frame the window paints
    // synchronously at open carries the world's data. gpui draws once at
    // open and only re-draws when the window server composites the
    // window (the display link gates on occlusion), so the first frame
    // is the shot.
    let warmed = match prewarm(&session, &opts) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("fno-app --shot: the world did not populate: {e}");
            return 1;
        }
    };
    gpui_platform::application().run(move |cx: &mut App| {
        // Accessory policy first. gpui pins the Regular policy at
        // finish-launching, so a Dock icon and the launch-activation
        // channel would otherwise open for every shot process. The shot
        // never activates: no Dock icon, no menu bar, and the window
        // below never becomes key (focus: false), so the user's key
        // window is untouched through the whole run.
        // SAFETY: plain read on this process's own NSApplication.
        let app: *mut AnyObject = unsafe { msg_send![class!(NSApplication), sharedApplication] };
        // SAFETY: plain setter on this process's own NSApplication; the
        // value 1 is NSApplicationActivationPolicyAccessory, so the
        // process never activates and no Dock icon appears.
        let _: bool = unsafe { msg_send![app, setActivationPolicy: 1isize] };
        let out = out.clone();
        let family = family.clone();
        let open = cx.open_window(shot_window_options(), move |window, cx| {
            configure_shot_window(cx);
            let root = crate::window::root_for_shot(
                &session,
                if mods_state.is_some() {
                    MainView::Terminal
                } else {
                    mode
                },
                pinned,
                warmed,
                family,
                font_size,
                find,
                opts.settings,
                opts.hosts,
                opts.update,
                empty_chat,
                cmd,
                sheet,
                draft,
                harness,
                first_run,
                diff,
                agents,
                mail,
                window,
                cx,
            );
            if let Some(state) = mods_state {
                let state = [
                    "connectors",
                    "skills",
                    "confirm",
                    "failed",
                    "sign-in",
                    "layout",
                    "shipped",
                    "fno",
                ]
                .into_iter()
                .find(|s| state.contains(s))
                .unwrap_or("plugins");
                root.update(cx, |root, _| {
                    crate::mods::seed_claude_shot(&mut root.ext, state);
                    root.main = MainView::Mods;
                });
            }
            root
        });
        cx.spawn(async move |cx| {
            finish_shot(cx, open, hold, hq, tap, ui, keys.as_deref(), &out).await;
        })
        .detach();
    });
    0
}

async fn finish_shot(
    cx: &mut gpui::AsyncApp,
    open: gpui::Task<gpui::Result<gpui::WindowHandle<crate::window::Root>>>,
    hold: bool,
    hq: Option<crate::HqShot>,
    tap: Option<(f64, f64)>,
    ui: Option<crate::UiShot>,
    keys: Option<&str>,
    out: &std::path::Path,
) {
    let handle = match open.await {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("fno-app --shot: the window did not open: {error}");
            cx.update(|cx| quit_shot(cx, 1));
            return;
        }
    };
    let w = cx.update(|cx| {
        // SAFETY: NSApp enumeration over this process's own windows only.
        let Some((_, _, occl, w)) = (unsafe { shot_window_id() }) else {
            eprintln!("fno-app --shot: the shot window did not open");
            remove_pin_dir(&pin_dir());
            cx.quit();
            std::process::exit(1);
        };
        // SAFETY: plain read of the window's own alpha claim.
        let alpha_after: f64 = unsafe { msg_send![w, alphaValue] };
        eprintln!("fno-app --shot: window birth alpha={alpha_after} occlusion={occl}");
        if (alpha_after - 0.01).abs() > 0.001 {
            eprintln!(
                "fno-app --shot: window alpha read back as {alpha_after}, expected about 0.01"
            );
            remove_pin_dir(&pin_dir());
            cx.quit();
            std::process::exit(1);
        }
        w
    });
    // The board feeds land after the first paint. Poll the board's settled flag,
    // refresh once the feeds land, then capture. The display link keeps running
    // at visible occlusion so the refresh presents for real. The optional tap
    // posts after the settle so the fold it opens presents before the capture.
    if !settle_then_tap(cx, &handle, w, hq, tap, ui, keys).await {
        eprintln!("fno-app --shot: the board feeds never settled; no frame captured");
        remove_pin_dir(&pin_dir());
        cx.update(|app| app.quit());
        std::process::exit(1);
    }
    // Hold mode leaves the near-invisible composited window up for a foreign
    // capturer, skips the raise and capture, and reads one-percent precision.
    let code = if hold {
        eprintln!("fno-app --shot: hold mode: the capture is skipped");
        std::thread::sleep(std::time::Duration::from_secs(8));
        0
    } else {
        // This is the shot's only visible window, a few frames longer than the
        // capture tool's runtime.
        capture_raised(cx, &handle, w, out).await
    };
    if code != 0 {
        eprintln!("fno-app --shot: the capture failed");
    }
    cx.update(|app| quit_shot(app, code));
}

/// End the shot with `code`: the pin dir goes first. A quit ends the
/// process before any drop runs, so the guard never fires on a quit. A
/// failed shot exits non-zero, or the quit would return 0 and hide it.
fn quit_shot(cx: &mut App, code: i32) {
    remove_pin_dir(&pin_dir());
    cx.quit();
    if code != 0 {
        std::process::exit(code);
    }
}

/// Hide the shot before its first draw so no full-alpha frame reaches the screen.
fn configure_shot_window(cx: &mut App) {
    // SAFETY: NSApp enumeration over this process's own windows only.
    let Some((_, _, _, w)) = (unsafe { shot_window_id() }) else {
        eprintln!("fno-app --shot: the shot window is missing during root creation");
        remove_pin_dir(&pin_dir());
        cx.quit();
        std::process::exit(1);
    };
    // The tile's precision lock re-arms on a full-alpha present. Measured:
    // fading at birth and raising for capture yields the same 244k colors as
    // an always-full-alpha control.
    // Off-screen windows never composite because GPUI gates its display link
    // on visible occlusion, and the capture tool cannot image them.
    // SAFETY: setter on the window this process owns; the floating
    // level keeps occlusion visible under covering windows.
    let _: () = unsafe { msg_send![w, setLevel: 3isize] };
    // SAFETY: setter on the window this process owns; mouse events
    // pass through, so nothing the user clicks reaches the window.
    let _: () = unsafe { msg_send![w, setIgnoresMouseEvents: true] };
    // SAFETY: setter on the window this process owns; sharing stays
    // read-only, the spelling the capture service accepts.
    let _: () = unsafe { msg_send![w, setSharingType: 1usize] };
    // SAFETY: setter on the window this process owns; one-percent
    // alpha composites the window without showing it.
    let _: () = unsafe { msg_send![w, setAlphaValue: 0.01f64] };
}

/// The shot window: a fixed, undecorated tile at (60, 60).
fn shot_window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(60.0), px(60.0)),
            size(px(shot_size().0), px(shot_size().1)),
        ))),
        titlebar: None,
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    }
}

/// This process's theme-pin dir. The leaf name is fixed: the workspace
/// row paints the cwd's name, so a pid in it would differ between frames.
/// The pid lives in the parent, which keeps concurrent shots apart.
fn pin_dir() -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!("fno-shot-pin-{}", std::process::id()))
        .join("demo")
}

/// Delete the pin dir and its per-process parent. Unix removes a
/// directory the process still sits in.
fn remove_pin_dir(dir: &std::path::Path) {
    std::fs::remove_dir_all(dir.parent().unwrap_or(dir)).ok();
}

/// Deletes the pin dir when the shot run returns.
struct PinGuard(std::path::PathBuf);

impl Drop for PinGuard {
    fn drop(&mut self) {
        remove_pin_dir(&self.0);
    }
}

/// Write the `[mux] theme` pin the ladder reads into `dir`.
fn write_pin(dir: &std::path::Path, theme: &str) -> std::io::Result<()> {
    std::fs::remove_dir_all(dir).ok();
    std::fs::create_dir_all(dir.join(".fno"))?;
    let name = if theme == "light" {
        THEME_LIGHT
    } else {
        THEME_DARK
    };
    let pin = format!("[mux]\ntheme = \"{name}\"\n");
    std::fs::write(dir.join(".fno/config.toml"), pin)?;
    seed_repo(dir);
    Ok(())
}

/// The demo pane runs in the pin dir, and the session panel's header names
/// the demo branch, so the dir is a repo on that branch with uncommitted
/// edits for the Changes card to count. The host's git config and hooks
/// stay out, so every shot paints the same counts. A failure leaves the
/// card reading "not a git repository" and the shot goes on.
fn seed_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        fno::process_admission::std_output(
            fno_proto::git::git_at(dir)
                .args(["-c", "commit.gpgsign=false", "-c", "user.name=demo"])
                .args(["-c", "user.email=demo@example.invalid"])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1"),
        )
        .is_ok_and(|o| o.status.success())
    };
    let write = |name: &str, body: &str| std::fs::write(dir.join(name), body).is_ok();
    let seeded = git(&["init", "-q", "-b", DEMO_BRANCH])
        && write("panel.rs", "fn panel() {}\n")
        && write("README.md", "# demo\n")
        && write(
            // Long on purpose, like DEMO_BRANCH: the Changes card renders
            // real numstat paths, so the overlong name exercises the path
            // line's clamp.
            "session-panel-environment-card-overlong-filename-demo.rs",
            "fn demo() {}\n",
        )
        && git(&[
            "add",
            "panel.rs",
            "README.md",
            "session-panel-environment-card-overlong-filename-demo.rs",
        ])
        && git(&["commit", "-q", "-m", "demo"])
        && write(
            "panel.rs",
            "fn panel() {\n    cards();\n}\n\nfn cards() {}\n",
        )
        && write("README.md", "# demo\n\nThe session panel.\n")
        && write(
            "session-panel-environment-card-overlong-filename-demo.rs",
            "fn demo() {\n    cards();\n}\n",
        );
    if !seeded {
        eprintln!("fno-app --shot: the demo repo seed failed; Changes reads no repo");
    }
}

/// Write the pin in a temp dir the process then chdirs into. A pin beats
/// the system appearance, so the shot paints the asked twin on any host.
/// The guard removes the dir when the run returns; a quit ends the process
/// first, so every quit removes it by hand. A failure prints and reads
/// `None`.
fn theme_pin(theme: &str) -> Option<PinGuard> {
    let dir = pin_dir();
    let guard = PinGuard(dir.clone());
    let set = write_pin(&dir, theme).and_then(|()| std::env::set_current_dir(&dir));
    if let Err(e) = set {
        eprintln!("fno-app --shot: {e}");
        return None;
    }
    Some(guard)
}

/// The session the frame attaches to, or `None` when the caller named
/// none. The no-server frame must not meet a real server, so it attaches
/// to a session no mux was ever started for. Any other frame needs a
/// named session: a fallback to `default` photographed the user's live
/// mux unasked.
fn shot_session(opts: &ShotOptions) -> Option<String> {
    let session = opts.session.clone().or_else(|| {
        (opts.first_run == Some(crate::FirstRunShot::NoServer))
            .then(|| format!("shot-no-server-{}", std::process::id()))
    });
    if session.is_none() {
        eprintln!("fno-app --shot: needs --session <name> of a throwaway world; the default session is the user's live mux. Use `fno mux app shot`: it builds an isolated world and ends its keepers. A server you start by hand restores the user's real squads and leaves its keepers behind");
    }
    session
}

/// The pre-warm: connect the link and drain events until the world's
/// first `Layout` arrives or the budget runs out. Returns the live link,
/// every event drained before the layout, and the receiver so the root
/// adopts the stream mid-flight.
/// The warmed link, or `None` for the no-server frame: it has no world to
/// wait for and attaches to a socket nobody listens on, so the offer paints.
fn prewarm(
    session: &str,
    opts: &ShotOptions,
) -> Result<Option<crate::link::WarmedLink>, crate::link::LinkError> {
    if opts.first_run == Some(crate::FirstRunShot::NoServer) {
        return Ok(None);
    }
    let seat = crate::link::Seat::for_shot(opts.own_world);
    crate::link::connect_warmed(session, PREWARM, seat).map(Some)
}

// The window-server reads the proof needs. CGWindowListCopyWindowInfo
// stays supported for window metadata; only CGWindowListCreateImage (the
// image fetch, replaced by ScreenCaptureKit below) is obsoleted. The
// window name reads only with screen-recording permission, so its
// absence is expected, never an error.
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void;
    static kCGWindowNumber: *const c_void;
    static kCGWindowName: *const c_void;
    static kCGWindowBounds: *const c_void;
    static kCGWindowLayer: *const c_void;
    static kCGWindowAlpha: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFDictionaryGetValueIfPresent(
        dict: *const c_void,
        key: *const c_void,
        value: *mut *const c_void,
    ) -> bool;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFRelease(cf: *const c_void);
}

/// SAFETY: `dict` is a CFDictionaryRef from CGWindowListCopyWindowInfo
/// and `key` a CFStringRef constant; CFNumberGetValue converts the
/// stored number to i64 itself.
unsafe fn cf_i64(dict: *const c_void, key: *const c_void) -> Option<i64> {
    if dict.is_null() {
        return None;
    }
    let mut v: *const c_void = std::ptr::null();
    if CFDictionaryGetValueIfPresent(dict, key, &mut v) && !v.is_null() {
        let mut out: i64 = 0;
        if CFNumberGetValue(v, 4, &mut out as *mut i64 as *mut c_void) {
            return Some(out);
        }
    }
    None
}

/// SAFETY: same contract as cf_i64, with a float64 conversion.
unsafe fn cf_f64(dict: *const c_void, key: *const c_void) -> Option<f64> {
    if dict.is_null() {
        return None;
    }
    let mut v: *const c_void = std::ptr::null();
    if CFDictionaryGetValueIfPresent(dict, key, &mut v) && !v.is_null() {
        let mut out: f64 = 0.0;
        if CFNumberGetValue(v, 6, &mut out as *mut f64 as *mut c_void) {
            return Some(out);
        }
    }
    None
}

/// SAFETY: `dict` is a CFDictionaryRef from CGWindowListCopyWindowInfo;
/// the CFString value is read as UTF-8 before anything is released.
unsafe fn cf_string(dict: *const c_void, key: *const c_void) -> Option<String> {
    let mut v: *const c_void = std::ptr::null();
    if CFDictionaryGetValueIfPresent(dict, key, &mut v) && !v.is_null() {
        let c: *const c_char = msg_send![v as *mut AnyObject, UTF8String];
        if !c.is_null() {
            return Some(CStr::from_ptr(c).to_string_lossy().into_owned());
        }
    }
    None
}

/// An NSString for the CG bounds-dictionary keys ("X", "Y", ...). The
/// CString is bound before its pointer enters msg_send, so the bytes
/// live through the call.
unsafe fn ns_string(s: &str) -> *const c_void {
    let c = CString::new(s).expect("constant key carries no interior NUL");
    let s: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()];
    s as *const c_void
}

/// Wait for the board feeds to settle, then post the optional tap and
/// let the frame it opened present before the capture. Returns false
/// when the feeds never settled, so the caller refuses the frame.
async fn settle_then_tap(
    cx: &mut gpui::AsyncApp,
    handle: &gpui::WindowHandle<crate::window::Root>,
    w: *mut AnyObject,
    hq: Option<crate::HqShot>,
    tap: Option<(f64, f64)>,
    ui: Option<crate::UiShot>,
    keys: Option<&str>,
) -> bool {
    if !wait_settled(cx, handle).await {
        return false;
    }
    // The HQ state opens after the settle, because it opens a row of the
    // board, and repaints twice: the legend reads the map's last paint.
    if let Some(hq) = hq {
        handle.update(cx, |root, _, cx| root.shot_hq(hq, cx)).ok();
        for _ in 0..2 {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            handle.update(cx, |_, window, _| window.refresh()).ok();
        }
    }
    // The keys land after the settle, so the pane already holds the
    // window's full width (the first render sent the Resize); the capture
    // waits for the pane's output to go quiet.
    if let Some(script) = keys {
        wait_frames_quiet(cx, handle).await;
        handle
            .update(cx, |root, _, cx| root.shot_keys(script, cx))
            .ok();
        wait_frames_quiet(cx, handle).await;
        handle.update(cx, |_, window, _| window.refresh()).ok();
    }
    // The unread read lands after the board; a seed painted before it would
    // be overwritten by the demo world's empty inbox.
    if ui == Some(crate::UiShot::Mail) {
        let deadline = std::time::Instant::now() + MAIL_READ_BUDGET;
        while std::time::Instant::now() < deadline
            && matches!(
                handle.update(cx, |root, _, _| {
                    root.mail_unread.is_none() || root.mail_threads.is_none()
                }),
                Ok(true)
            )
        {
            cx.background_executor().timer(SETTLE_POLL).await;
        }
    }
    // The overlay opens through the same Root method a click calls.
    if let Some(ui) = ui {
        handle
            .update(cx, |root, window, cx| root.shot_ui(ui, window, cx))
            .ok();
        cx.background_executor()
            .timer(Duration::from_millis(300))
            .await;
        handle.update(cx, |root, _, _| root.shot_ui_after(ui)).ok();
        cx.background_executor()
            .timer(Duration::from_millis(400))
            .await;
        handle.update(cx, |_, window, _| window.refresh()).ok();
    }
    // The tap: one real click inside the shot window before the
    // capture. The events queue in the app and run its own mouse
    // path, so the fold opens the way a user's click opens it,
    // not through a seeded state.
    if let Some((tx, ty)) = tap {
        // SAFETY: reads on the window this process owns.
        unsafe { tap_window_point(w, tx, ty) };
        // The yield lets the run loop dispatch the queued click.
        cx.background_executor()
            .timer(Duration::from_millis(300))
            .await;
        handle.update(cx, |_, window, _| window.refresh()).ok();
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
    }
    true
}

/// The longest the mail shot waits for the first mail reads: just past the
/// door's own 20 s timeout.
const MAIL_READ_BUDGET: Duration = Duration::from_secs(21);

/// How long the frame count must hold still for a pane to count as quiet.
const KEYS_QUIET: Duration = Duration::from_millis(600);

/// The longest the pane may keep painting before the capture goes ahead.
const KEYS_BUDGET: Duration = Duration::from_secs(15);

/// Poll until no pane frame has landed for [`KEYS_QUIET`], or the budget runs out.
async fn wait_frames_quiet(
    cx: &mut gpui::AsyncApp,
    handle: &gpui::WindowHandle<crate::window::Root>,
) {
    let deadline = std::time::Instant::now() + KEYS_BUDGET;
    let mut last = None;
    let mut since = std::time::Instant::now();
    while std::time::Instant::now() < deadline {
        let Ok(frames) = handle.update(cx, |root, _, _| root.frame_count) else {
            return;
        };
        if last != Some(frames) {
            last = Some(frames);
            since = std::time::Instant::now();
        } else if since.elapsed() >= KEYS_QUIET {
            return;
        }
        cx.background_executor().timer(SETTLE_POLL).await;
    }
}

/// The bytes a `--shot-keys` script types: a literal `\n` escape or a real
/// newline is Enter (a terminal's carriage return), `\t` is Tab, `\\` is
/// one backslash, anything else passes through.
pub(crate) fn key_bytes(script: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(script.len());
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        let mapped = match (c, chars.peek()) {
            ('\\', Some('n')) => Some('\r'),
            ('\\', Some('t')) => Some('\t'),
            ('\\', Some('\\')) => Some('\\'),
            ('\n', _) => {
                out.push(b'\r');
                continue;
            }
            _ => None,
        };
        match mapped {
            Some(m) => {
                chars.next();
                out.extend_from_slice(m.to_string().as_bytes());
            }
            None => out.extend_from_slice(c.to_string().as_bytes()),
        }
    }
    out
}

/// Poll until the board has read every feed and the chat's event count
/// held still for one poll, or the budget runs out. The capture wants
/// the settled feeds in the model the frame renders. Returns whether it
/// settled.
async fn wait_settled(
    cx: &mut gpui::AsyncApp,
    handle: &gpui::WindowHandle<crate::window::Root>,
) -> bool {
    let deadline = std::time::Instant::now() + SETTLE_BUDGET;
    let mut settled = false;
    let mut last_events = None;
    while std::time::Instant::now() < deadline {
        let read = handle.update(cx, |root, _, _| {
            (root.board.read_yet(), root.chat.conv.events)
        });
        if let Ok((read_yet, events)) = read {
            // The board feeds land first; the chat stream keeps folding
            // events after that. Settled means the board is read AND the
            // chat's event count held still for one poll, so the last
            // assistant rows are in the model the frame renders.
            if read_yet && last_events == Some(events) {
                settled = true;
                break;
            }
            last_events = Some(events);
        }
        cx.background_executor().timer(SETTLE_POLL).await;
    }
    settled
}

/// The window-server truth about the shot window at a named moment:
/// layer, alpha and bounds from CGWindowListCopyWindowInfo, read before
/// and after the capture so the proof shows the window lived across it.
/// Returns whether the id was present.
fn log_window_live(window_id: u32, when: &str) -> bool {
    // SAFETY: the list is a Copy-rule result released below; every value
    // read is consumed before the release.
    let list = unsafe { CGWindowListCopyWindowInfo(0, 0) };
    if list.is_null() {
        eprintln!("fno-app --shot: window-live[{when}]: the window server returned no list");
        return false;
    }
    // SAFETY: indices stay inside 0..count of the live list, and every
    // value read out of it is consumed before the release below.
    let found = unsafe {
        let n = CFArrayGetCount(list);
        let mut hit = false;
        for i in 0..n {
            let dict = CFArrayGetValueAtIndex(list, i);
            if cf_i64(dict, kCGWindowNumber) == Some(window_id as i64) {
                let mut b: *const c_void = std::ptr::null();
                CFDictionaryGetValueIfPresent(dict, kCGWindowBounds, &mut b);
                let x = cf_f64(b, ns_string("X")).unwrap_or(-1.0);
                let y = cf_f64(b, ns_string("Y")).unwrap_or(-1.0);
                let w = cf_f64(b, ns_string("Width")).unwrap_or(-1.0);
                let h = cf_f64(b, ns_string("Height")).unwrap_or(-1.0);
                let layer = cf_i64(dict, kCGWindowLayer).unwrap_or(i64::MIN);
                let alpha = cf_f64(dict, kCGWindowAlpha).unwrap_or(-1.0);
                let name = cf_string(dict, kCGWindowName);
                eprintln!(
                    "fno-app --shot: window-live[{when}]: id={window_id} layer={layer} alpha={alpha} bounds=({x:.0},{y:.0} {w:.0}x{h:.0}) name={name:?}"
                );
                hit = true;
                break;
            }
        }
        if !hit {
            eprintln!(
                "fno-app --shot: window-live[{when}]: id={window_id} ABSENT from the window-server list ({n} windows)"
            );
        }
        hit
    };
    // SAFETY: releases the Copy-rule list read above; nothing borrows it.
    unsafe { CFRelease(list) };
    // The on-screen-only list is the liveness read: the window must sit
    // in the server's list at capture time (it does; the proof line
    // reads true). Invisibility comes from the alpha, not the list.
    // SAFETY: a Copy-rule result, released after the read below.
    let only = unsafe { CGWindowListCopyWindowInfo(1, 0) };
    if !only.is_null() {
        // SAFETY: indices stay inside 0..count of the live list.
        let present = unsafe {
            let n = CFArrayGetCount(only);
            let mut hit = false;
            for i in 0..n {
                let d = CFArrayGetValueAtIndex(only, i);
                if cf_i64(d, kCGWindowNumber) == Some(window_id as i64) {
                    hit = true;
                    break;
                }
            }
            hit
        };
        eprintln!("fno-app --shot: window-live[{when}]: on-screen-only list: {present}");
        // SAFETY: releases the Copy-rule list read above; nothing borrows it.
        unsafe { CFRelease(only) };
    }
    found
}

/// The alpha the window server lists for `window_id`. `None` when the
/// list is unreadable or the window is absent.
fn server_alpha(window_id: u32) -> Option<f64> {
    // SAFETY: the list is a Copy-rule result released below; the value
    // read out of it is consumed before the release.
    let list = unsafe { CGWindowListCopyWindowInfo(0, 0) };
    if list.is_null() {
        return None;
    }
    // SAFETY: indices stay inside 0..count of the live list, and the
    // value read out of it is consumed before the release below.
    let alpha = unsafe {
        let mut alpha = None;
        for i in 0..CFArrayGetCount(list) {
            let dict = CFArrayGetValueAtIndex(list, i);
            if cf_i64(dict, kCGWindowNumber) == Some(window_id as i64) {
                alpha = cf_f64(dict, kCGWindowAlpha);
                break;
            }
        }
        alpha
    };
    // SAFETY: releases the Copy-rule list read above; nothing borrows it.
    unsafe { CFRelease(list) };
    alpha
}

/// The capture phase: the run's one full-alpha present. Raise, wait for
/// the window server to list the raise, present one fresh frame, capture,
/// restore. The code is the capture's, or 1 when the raise never reaches
/// the server: that capture reads one-percent precision, which crushes
/// color, so the shot refuses instead of handing the frame off as a look.
async fn capture_raised(
    cx: &mut gpui::AsyncApp,
    handle: &gpui::WindowHandle<crate::window::Root>,
    w: *mut AnyObject,
    out: &std::path::Path,
) -> i32 {
    // SAFETY: setter on the window this process owns.
    let _: () = unsafe { msg_send![w, setAlphaValue: 1.0f64] };
    handle.update(cx, |_, window, _| window.refresh()).ok();
    // The server's composited tile re-composites only when a frame
    // presents, and its color precision keys to the alpha at composite
    // time. The raise reaches the server when the run loop turns, and the
    // capture blocks this thread from its first read to its last. So the
    // turn comes first: with no yield the server read alpha 0.01 before
    // and after 4 of 4 captures, and each frame held 10 distinct colors.
    // SAFETY: plain read of the window's own number.
    let window_id: i64 = unsafe { msg_send![w, windowNumber] };
    let deadline = std::time::Instant::now() + RAISE_BUDGET;
    while server_alpha(window_id as u32).is_some_and(|a| a < 0.999) {
        if std::time::Instant::now() >= deadline {
            // SAFETY: plain read of the window's own alpha claim.
            let claimed: f64 = unsafe { msg_send![w, alphaValue] };
            eprintln!(
                "fno-app --shot: the window server still lists the shot window below full alpha after {RAISE_BUDGET:?}, while the window claims {claimed}; that capture crushes color, so the shot refuses"
            );
            // SAFETY: symmetric restore of the raise above.
            let _: () = unsafe { msg_send![w, setAlphaValue: 0.01f64] };
            return 1;
        }
        cx.background_executor().timer(RAISE_POLL).await;
    }
    handle.update(cx, |_, window, _| window.refresh()).ok();
    cx.background_executor().timer(RAISE_SETTLE).await;
    let code = capture_to_png(out);
    if code != 0 {
        // A failed capture leaves no artifact at `out`: the caller reads
        // the path only on success, and a partial or unreadable png on
        // disk would stand in for the shot.
        remove_artifact(out);
    }
    // SAFETY: symmetric restore of the raise above.
    let _: () = unsafe { msg_send![w, setAlphaValue: 0.01f64] };
    code
}

/// Capture the app's window buffer at one-percent alpha. The window
/// server composites the ordered window at the normal level, so the
/// buffer holds the painted frame and gpui's display link keeps
/// presenting, while the user's screen shows nothing perceptible (one
/// percent alpha, mouse events pass through) and no focus moves (the
/// window never becomes key). The capture runs in Apple's SCK-backed
/// tool: the in-process ScreenCaptureKit reply decode crashes this
/// binary in every process shape it tried, while the same window
/// captures cleanly from any foreign process. The proof lines land on
/// stderr: the TCC preflight read, the window-server liveness
/// before and after the capture, and the helper's own lines.
fn capture_to_png(out: &std::path::Path) -> i32 {
    // SAFETY: NSApp enumeration over this process's own windows only.
    let Some((window_id, _scale, occlusion, _w)) = (unsafe { shot_window_id() }) else {
        eprintln!("fno-app --shot: no capturable fno window in this process");
        return 1;
    };
    // The occlusion visible bit is the settled frame's precondition: a
    // window covering the shot rect stops gpui's display link, and the
    // buffer freezes at first paint. Fail loudly instead of handing a
    // first-paint frame off as a settled one.
    if occlusion & 2 == 0 {
        eprintln!(
            "fno-app --shot: the shot window reads fully occluded (occlusion={occlusion}); a window covers the shot rect, so the frame would hold first paint"
        );
        return 1;
    }
    // SAFETY: a plain read; it returns a bool and touches no pointer.
    let preflight = unsafe { CGPreflightScreenCaptureAccess() };
    eprintln!("fno-app --shot: preflight screen-capture access: {preflight}");
    let before = log_window_live(window_id, "before-capture");
    std::thread::sleep(std::time::Duration::from_millis(200));
    // The caller raised the window to full alpha and presented a fresh
    // frame before invoking this, so the server's composited tiles hold
    // full-precision pixels under a full-alpha window (see the spawn's
    // capture phase). The capture runs in Apple's own SCK-backed tool:
    // the in-process SCScreenshotManager reply decode crashes this
    // binary in every process shape it tried (gpui and helper alike),
    // while the same window captures cleanly from any foreign process.
    // -o drops the shadow margins, -x stays silent.
    let tool = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-o", "-x", "-l", &window_id.to_string()])
        .arg(out)
        .status();
    match tool {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!(
                "fno-app --shot: the capture tool exited {:?} (window lived before: {before})",
                s.code()
            );
            return 1;
        }
        Err(e) => {
            eprintln!("fno-app --shot: the capture tool failed to run: {e}");
            return 1;
        }
    }
    let after = log_window_live(window_id, "after-capture");
    if !after {
        eprintln!("fno-app --shot: the window left the window-server list during the capture");
    }
    if let Err(e) = flatten_png(out) {
        eprintln!("fno-app --shot: the frame failed to flatten: {e}");
        return 1;
    }
    println!("shot wrote {}", out.display());
    0
}

/// The artifact contract's removal arm: a failed capture leaves no png
/// at `out`, and a removal that fails is named on stderr, since a
/// surviving artifact would stand in for the shot. A refusal that
/// fired before the capture tool ran leaves no file, so a missing
/// file removes quietly.
fn remove_artifact(out: &std::path::Path) {
    match std::fs::remove_file(out) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => eprintln!("fno-app --shot: could not remove {}: {err}", out.display()),
    }
}

/// Why a flatten fails: the file layer, the png codec, or a capture
/// shape the flattener does not parse. Typed, per R6.
#[derive(Debug)]
enum FrameError {
    Io(std::io::Error),
    Png(String),
    Shape,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "{e}"),
            FrameError::Png(e) => write!(f, "png: {e}"),
            FrameError::Shape => write!(f, "the capture is not RGBA8"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Composite the captured frame onto the theme fill. The window server
/// bakes the window's one-percent alpha into the capture's own alpha
/// channel, so a viewer composites the frame on white and reads it
/// nearly blank. Every pixel's alpha lands fully opaque and the RGB
/// keeps the pixels as painted.
fn flatten_png(path: &std::path::Path) -> Result<(), FrameError> {
    let file = std::fs::File::open(path).map_err(FrameError::Io)?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder
        .read_info()
        .map_err(|e| FrameError::Png(e.to_string()))?;
    let info = reader.info().clone();
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err(FrameError::Shape);
    }
    let Some(size) = reader.output_buffer_size() else {
        return Err(FrameError::Shape);
    };
    let mut buf = vec![0u8; size];
    reader
        .next_frame(&mut buf)
        .map_err(|e| FrameError::Png(e.to_string()))?;
    // The capture phase reads full alpha, so the RGB holds the render as
    // painted; this pin stays as the backstop that makes any residual
    // alpha in the tool's output opaque. Blend or rescale the RGB and
    // the content crushes toward the background, so the flatten only
    // ever pins alpha and keeps the pixels.
    for px in buf.chunks_exact_mut(4) {
        let [_, _, _, a] = px else {
            continue;
        };
        *a = 255;
    }
    let file = std::fs::File::create(path).map_err(FrameError::Io)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), info.width, info.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| FrameError::Png(e.to_string()))?;
    writer
        .write_image_data(&buf)
        .map_err(|e| FrameError::Png(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| FrameError::Png(e.to_string()))?;
    Ok(())
}

/// One real left click at the window-relative logical point. The down
/// and up go into NSApp's own event queue, addressed to the shot window
/// by number, so AppKit dispatches them to the view's mouseDown and
/// mouseUp exactly as it would a user's click. The window server never
/// hit-tests them. A CGEvent posted to the pid at the same point left
/// the fold shut in both themes (measured). The click-through flag stays up the whole
/// time, so no user click can reach the shot window. The events only
/// dispatch once the caller yields to the run loop. SAFETY: reads and
/// class-method calls on the window this process owns.
unsafe fn tap_window_point(w: *mut AnyObject, tx: f64, ty: f64) {
    let frame: NSRect = msg_send![w, frame];
    let num: isize = msg_send![w, windowNumber];
    // AppKit window coordinates put the origin at the bottom left.
    let at = NSPoint {
        x: tx,
        y: frame.size.height - ty,
    };
    eprintln!(
        "fno-app --shot: tap window ({tx},{ty}) -> window-local ({:.0},{:.0})",
        at.x, at.y
    );
    let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
    // NSEventTypeLeftMouseDown=1, NSEventTypeLeftMouseUp=2.
    for kind in [1usize, 2usize] {
        let ev: *mut AnyObject = msg_send![class!(NSEvent),
            mouseEventWithType: kind,
            location: at,
            modifierFlags: 0usize,
            timestamp: 0f64,
            windowNumber: num,
            context: std::ptr::null_mut::<AnyObject>(),
            eventNumber: 0isize,
            clickCount: 1isize,
            pressure: 1f32];
        if ev.is_null() {
            eprintln!("fno-app --shot: the tap event did not create");
            return;
        }
        let _: () = msg_send![app, postEvent: ev, atStart: false];
    }
}

/// The app's one window and its backing scale, found through
/// NSApplication's own list: the process is single-window, so the first
/// entry with a positive window number is the shot. This read only
/// enumerates; the visibility setters run in the root-view closure
/// before the window's first draw.
unsafe fn shot_window_id() -> Option<(u32, f64, usize, *mut AnyObject)> {
    let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
    let windows: *mut AnyObject = msg_send![app, windows];
    let count: usize = msg_send![windows, count];
    let mut chosen: Option<(*mut AnyObject, isize)> = None;
    for i in 0..count {
        let w: *mut AnyObject = msg_send![windows, objectAtIndex: i];
        let num: isize = msg_send![w, windowNumber];
        if num <= 0 {
            continue;
        }
        let frame: NSRect = msg_send![w, frame];
        eprintln!(
            "fno-app --shot: window candidate: number={num} frame=({:.0},{:.0} {:.0}x{:.0})",
            frame.origin.x, frame.origin.y, frame.size.width, frame.size.height
        );
        let is_shot =
            frame.size.width == shot_size().0 as f64 && frame.size.height == shot_size().1 as f64;
        if is_shot && chosen.is_none() {
            chosen = Some((w, num));
        }
    }
    let Some((w, num)) = chosen.or_else(|| {
        // Fallback: the first positive-numbered window.
        (0..count).find_map(|i| {
            let w: *mut AnyObject = msg_send![windows, objectAtIndex: i];
            let num: isize = msg_send![w, windowNumber];
            (num > 0).then_some((w, num))
        })
    }) else {
        return None;
    };
    // SAFETY: plain reads on the window this process owns.
    let occl: usize = msg_send![w, occlusionState];
    let scale: f64 = msg_send![w, backingScaleFactor];
    Some((num as u32, scale, occl, w))
}

/// The `--shot-ui` and `--shot-keys` drivers: each opens or types what a
/// real click or key would, so the capture paints the live code path.
impl crate::window::Root {
    /// `--shot-ui`: open one overlay the way its click opens it.
    pub(super) fn shot_ui(
        &mut self,
        ui: crate::UiShot,
        window: &gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        match ui {
            crate::UiShot::RemoteHosts
            | crate::UiShot::RemoteCode
            | crate::UiShot::RemoteChat
            | crate::UiShot::RemoteTerminal
            | crate::UiShot::RemoteOldServer
            | crate::UiShot::RemoteReconnect => {
                self.board = fno::app_api::web_hq::Board::default();
                self.target = crate::link::Target::Remote {
                    host: fno::app_api::gateway_dial::PairedHost {
                        name: "demo-host".into(),
                        host: "demo-host".into(),
                        port: 443,
                        path: "/gateway".into(),
                        gateway_public: [0; 32],
                        device_private: [0; 32],
                        session: "demo".into(),
                        paired_at: 0,
                    },
                    session: "demo".into(),
                };
                self.main = if ui == crate::UiShot::RemoteTerminal {
                    crate::MainView::Terminal
                } else {
                    crate::MainView::Chat
                };
                match ui {
                    crate::UiShot::RemoteHosts | crate::UiShot::RemoteCode => {
                        self.open_hosts(cx);
                        if ui == crate::UiShot::RemoteCode {
                            if let Some(state) = self.hosts.as_mut() {
                                state.pairing = true;
                                state.code = Some("123456".into());
                                state.note = None;
                            }
                        }
                    }
                    crate::UiShot::RemoteOldServer => {
                        self.closed = Some(
                            crate::link::ServerTooOld {
                                session: "demo-host".into(),
                                found: Some(130),
                                need: 131,
                            }
                            .to_string(),
                        )
                    }
                    crate::UiShot::RemoteReconnect => {
                        self.closed = Some("demo-host disconnected. Reconnecting…".into());
                        self._retry = Some(gpui::Task::ready(()));
                    }
                    _ => {}
                }
            }
            crate::UiShot::RowMenu | crate::UiShot::RowMenuNode => {
                // The row with a session id offers the full menu.
                let name = self
                    .layout
                    .agents
                    .iter()
                    .find(|a| a.harness_session_id.is_some())
                    .or_else(|| self.layout.agents.first())
                    .map(|a| a.name.clone());
                if let Some(name) = name {
                    // The node variant binds one first, so the menu shows the
                    // row a worker with a node gets.
                    if ui == crate::UiShot::RowMenuNode {
                        if let Some(a) = self.layout.agents.iter_mut().find(|a| a.name == name) {
                            a.node = Some("node-demo".into());
                        }
                    }
                    let at = gpui::point(gpui::px(150.0), gpui::px(150.0));
                    self.agent_menu_open(&name, at, window, cx);
                }
            }
            crate::UiShot::TabRename => {
                let tab = self
                    .layout
                    .squads
                    .iter()
                    .find(|s| s.id == self.layout.active_squad)
                    .and_then(|s| s.tabs.first())
                    .map(|t| t.id);
                if let Some(tab) = tab {
                    self.rename_tab(tab, cx);
                    // A named tab mid-edit: the field holds the name being typed.
                    if let Some(r) = self.rename.as_mut() {
                        r.field =
                            crate::ui::LineField::seeded("api-server", fno::proto::MAX_TAB_NAME);
                    }
                }
            }
            // The shell prints enough lines to fill its history; the second
            // phase scrolls the pane back through a real frame.
            crate::UiShot::Scrolled => self.pane_input(b"seq 1 120\r".to_vec(), cx),
            crate::UiShot::PrSheet => self.open_demo_pr_sheet(cx),
            crate::UiShot::Mail => self.shot_mail(cx),
        }
    }

    /// `--shot-ui mail`: three unread rows for the badge and panel, and a
    /// chat that ends on a mail band with its first card open.
    fn shot_mail(&mut self, cx: &mut gpui::Context<Self>) {
        use fno::app_api::mail_door::UnreadRow;
        use fno::proto::chat_event::{ChatBody, ChatEvent, ContentPart, SourceRef, UserOrigin};
        let mails = [
            (
                "zenobia",
                "fmail-1a2b3c4d5e6f",
                "The review is posted; two findings need a look.",
            ),
            ("candor", "fmail-2b3c4d5e6f7a", "CI is green on the head."),
            (
                "atticus",
                "fmail-3c4d5e6f7a8b",
                "Merged the base; ready for your pass.",
            ),
        ];
        let row = |from: &str, to: &str, id: &str, body: &str| UnreadRow {
            id: id.into(),
            thread: format!("thread-{id}"),
            from: from.into(),
            to: to.into(),
            kind: "note".into(),
            ts: "2026-12-19T09:00:00Z".into(),
            in_reply_to: None,
            body: body.into(),
        };
        // The focused demo agent, so its section has a thread.
        let focused = self
            .layout
            .agents
            .iter()
            .find(|a| a.pane_id == Some(self.layout.focus))
            .map_or_else(|| "zenobia".to_string(), |a| a.name.clone());
        self.mail_unread = Some(
            mails
                .iter()
                .map(|(from, id, body)| row(from, "fno", id, body))
                .collect(),
        );
        let mut threads = self.mail_unread.clone().unwrap_or_default();
        threads.push(row(
            "candor",
            &focused,
            "fmail-4d5e6f7a8b9c",
            "Your branch is behind main.",
        ));
        threads.push(row(
            "atticus",
            "candor",
            "fmail-5e6f7a8b9c0d",
            "Taking the docs PR.",
        ));
        self.mail_threads = Some(threads);
        for (from, id, body) in mails.iter().take(2) {
            let seq = self.chat.conv.events;
            self.chat.conv.push(ChatEvent {
                seq,
                at_ms: Some(1_766_134_800_000 + seq as i64 * 60_000),
                source: SourceRef::Line { offset: seq },
                body: ChatBody::UserMessage {
                    id: format!("shot-{id}"),
                    origin: UserOrigin::Mail {
                        sender: (*from).into(),
                        id: (*id).into(),
                    },
                    parts: vec![ContentPart::Text {
                        text: format!("`@{from} · {id}`\n{body}"),
                    }],
                },
            });
        }
        // A held release under the live band: its one group line, opened.
        let window = "sent 17:24 to 18:23 · held 9m";
        for (n, (from, id, body)) in mails.iter().enumerate() {
            let seq = self.chat.conv.events;
            self.chat.conv.push(ChatEvent {
                seq,
                at_ms: Some(1_766_134_800_000 + seq as i64 * 60_000),
                source: SourceRef::Line { offset: seq },
                body: ChatBody::UserMessage {
                    id: fno_mail::delivered::held_row_id(mails.len(), window, "shot", n),
                    origin: UserOrigin::Mail {
                        sender: (*from).into(),
                        id: (*id).into(),
                    },
                    parts: vec![ContentPart::Text {
                        text: (*body).into(),
                    }],
                },
            });
        }
        let release = self.chat.conv.items.len().saturating_sub(1);
        self.chat.conv.band_open.insert(release);
        let band = release.saturating_sub(1);
        self.chat.conv.band_open.insert(band);
        self.chat.conv.mail_open.insert((band, 0));
        self.chat.list.reset(self.chat.conv.items.len());
        self.right.mode = crate::right_pane::Mode::Mail;
        self.right.saved.open = true;
        cx.notify();
    }

    /// `--shot-keys`: the script lands in the focused pane as typed.
    pub(super) fn shot_keys(&mut self, script: &str, cx: &mut gpui::Context<Self>) {
        self.pane_input(key_bytes(script), cx);
    }

    /// `--shot-ui`, after the first phase had time to land.
    pub(super) fn shot_ui_after(&mut self, ui: crate::UiShot) {
        if ui == crate::UiShot::Scrolled {
            let pane = self.layout.focus;
            self.send(fno::proto::ClientMsg::PaneScroll { pane, delta: 30 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_dir_holds_the_theme_and_the_guard_removes_it() {
        let root = std::env::temp_dir().join(format!("fno-shot-pin-test-{}", std::process::id()));
        let dir = root.join("demo");
        write_pin(&dir, "light").unwrap();
        let cfg = std::fs::read_to_string(dir.join(".fno/config.toml")).unwrap();
        assert!(cfg.contains(THEME_LIGHT));
        drop(PinGuard(dir.clone()));
        assert!(!root.exists());
        assert_eq!(pin_dir().file_name().and_then(|n| n.to_str()), Some("demo"));
    }

    #[test]
    fn key_script_escapes_become_terminal_bytes() {
        assert_eq!(key_bytes("ls\\n"), b"ls\r");
        assert_eq!(key_bytes("a\nb\\tc\\\\"), b"a\rb\tc\\");
        assert_eq!(key_bytes("echo \\x"), b"echo \\x");
    }
}
