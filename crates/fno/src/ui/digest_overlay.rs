//! Attach-time "while you were gone" catch-up overlay (x-aaaa, client half).
//!
//! On attach the client asks: was I away from this mux session long enough to
//! want a catch-up? If so it shells out to `fno-agent digest --json` for the
//! focused pane's node and renders the ranked lines as a dismissable overlay.
//!
//! Two plan premises did not hold and are handled here:
//!   - The server has NO attach/detach timestamps (the `Client` struct carries
//!     none; `Info` is a frozen wire message). So "last detach age" is tracked
//!     CLIENT-LOCAL: [`record_detach`] writes epoch seconds keyed by mux session
//!     under the mux dir; [`read_detach_secs`] reads it on attach. Epoch seconds
//!     (not RFC3339) keep the age math to integer subtraction — no calendar code
//!     in a crate with no date library.
//!   - The mux "session" is a GROUPING name ("main" / `FNO_SESSION`), never the
//!     fno session id the digest folds on. The bridge is the focused pane's cwd:
//!     its basename is the worktree = node id, which `fno-agent digest` resolves
//!     to the session via the ledger. If the cwd yields nothing resolvable the
//!     fold returns empty and the overlay stays quiet (fail-open, AC-error).
//!
//! Config (`config.mux.attach_digest` + `attach_digest_threshold_min`) is read
//! straight from config.toml (Pattern B) because the interactive attach path
//! has no Python launcher to translate a knob into an env var.

use crate::proto;
use crate::text_style::{TLine, TextStyle};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(test)]
pub(crate) static ENVIRONMENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

const DEFAULT_THRESHOLD_MIN: u64 = 10;
/// Fail-open budget for the fold shell-out; a slow `fno-agent` yields no
/// overlay rather than stalling the attach (AC-error: >800ms => no overlay).
const SHELLOUT_TIMEOUT: Duration = Duration::from_millis(800);

/// Seconds since the epoch, or 0 if the clock is before it (never in practice).
///
/// `FNO_DEMO_EPOCH` freezes this clock for the demo shoots: a seeded board's
/// ages and recency windows then read the same on every shoot, so the frames
/// compare sees paint, never clock noise. Set only by the demo scripts; a
/// production process never carries it.
pub fn now_secs() -> u64 {
    if let Ok(epoch) = std::env::var("FNO_DEMO_EPOCH") {
        if let Ok(secs) = epoch.trim().parse::<u64>() {
            return secs;
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The client-local detach-time file for a mux session, under the mux dir.
fn detach_file(session: &str) -> Option<PathBuf> {
    // Reject a session name that could escape the dir (mirrors socket_path's
    // guard); `proto::socket_path` already validates, but this file is written
    // independently so it re-checks the one dangerous shape.
    if session.is_empty() || session.contains('/') || session.contains("..") {
        return None;
    }
    Some(proto::mux_dir().join(format!("{session}.detach")))
}

/// Record "detached now" for `session`. Best-effort: a write failure is silent
/// (the worst case is a missing catch-up on the next attach, never a crash).
pub fn record_detach(session: &str) {
    let Some(path) = detach_file(session) else {
        return;
    };
    let _ = proto::ensure_private_dir(&proto::mux_dir());
    let _ = std::fs::write(&path, now_secs().to_string());
}

/// Read the last-detach epoch seconds for `session`, if any.
pub fn read_detach_secs(session: &str) -> Option<u64> {
    let path = detach_file(session)?;
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// The node/worktree selector for the digest: the basename of the focused
/// squad's cwd. Empty when the cwd is unknown/degraded.
pub fn selector_from_cwd(cwd: &str) -> Option<String> {
    let base = cwd.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    (!base.is_empty()).then(|| base.to_string())
}

// ── config (Pattern B: read config.toml directly) ─────────────────────────

/// `config.mux.attach_digest` (default ON) — gate the overlay entirely.
pub fn attach_digest_enabled(cwd: &Path) -> bool {
    mux_bool(cwd, "attach_digest", true)
}

/// `config.mux.hover_focus` (default ON) — the focus-follows-mouse off-switch
///. Latched once at client startup. Lives here because this module owns
/// the `fno` crate's `config.mux.*` reader (mirrors `attach_digest_enabled`).
pub fn hover_focus_enabled(cwd: &Path) -> bool {
    mux_bool(cwd, "hover_focus", true)
}

/// `config.mux.card_graph` (default `activity`) — what the sideline card's
/// graph slot plots. `activity` draws the tool-call ramp, blank until two
/// intervals exist; `context` draws the context percent's fill bar, steady
/// for the whole session. The slot never switches between them mid-session.
/// Latched once at client startup. Anything unparsable reads the default.
pub fn card_graph(cwd: &Path) -> crate::client::CardGraph {
    match mux_str(cwd, "card_graph").as_deref() {
        Some("context") => crate::client::CardGraph::Context,
        _ => crate::client::CardGraph::Activity,
    }
}

/// `config.mux.status_row` (default ON), latched once at client startup.
pub fn status_row_enabled(cwd: &Path) -> bool {
    mux_bool(cwd, "status_row", true)
}

/// `config.mux.paint_background` (default ON) - the OSC background
/// takeover's kill switch. OFF = fno never writes the terminal's default
/// colors and never restores them; the terminal's own scheme stays.
pub fn paint_background_enabled(cwd: &Path) -> bool {
    mux_bool(cwd, "paint_background", true)
}

/// `config.mux.load_readout`: `detailed` shows the raw load numbers; any
/// other value reads as `simple` (the default), plain words a person reads.
pub fn load_readout_detailed(cwd: &Path) -> bool {
    mux_str(cwd, "load_readout").is_some_and(|v| v.trim() == "detailed")
}

/// `config.resource_meter.enabled` (default OFF) - the whole-machine meter's
/// toggle. OFF because the meter needs `macmon` on PATH, which fno core does
/// not depend on; a meter that silently renders nothing must not ship on.
pub fn resource_meter_enabled(cwd: &Path) -> bool {
    section_bool(cwd, "resource_meter", "enabled", false)
}

/// `config.resource_meter.refresh_seconds` (default 5) - the meter's sample
/// cadence. Saturating: an absurd value must not overflow the sleep.
pub fn resource_meter_refresh_secs(cwd: &Path) -> u64 {
    config_str(cwd, "resource_meter", "refresh_seconds")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(5)
        .max(1)
}

/// `config.mux.theme`: the chrome palette name, latched once at client
/// startup. An unset key reads as `None` (meaning "no preference") and
/// resolves to the brand default: `footnote-superscript`, or
/// `footnote-paper` when the terminal reports a light background - the OSC
/// 11 answer at client start, else the `COLORFGBG` ladder. An UNKNOWN name
/// also resolves to the default but carries a notice through the same
/// channel a refused keymap rebind uses, because a config that is quietly
/// ignored is indistinguishable from one never written. The
/// `mux.theme.brand` / `mux.theme.needs_you` role overrides fold in here
/// and at the settings modal's swap, so they hold under every theme.
///
/// The third tuple leg is the inference flag: `true` when no config named a
/// theme, so the theme was CHOSEN FOR the terminal. An inferred light theme
/// (paper) does not repaint the ground: the operator's own light bg and fg
/// stay exactly as the terminal had them (the theme-ground ruling) - the theme
/// contributes only the chrome colors, which were tuned against a light
/// ground. An EXPLICIT paper pick still paints: the operator named it.
pub fn theme_for(
    cwd: &Path,
) -> (
    crate::theme::Theme,
    Option<crate::keys::KeymapWarning>,
    bool,
) {
    theme_resolved(cwd, None)
}

/// [`theme_for`] with the client's ground signal folded in: `osc_light` is
/// the OSC 11 answer taken at client start, `None` when the terminal never
/// answered so the `COLORFGBG` ladder decides. The server's spawn path calls
/// [`theme_for`], which never asks a terminal - the server may have none,
/// and a pane spawn must not pause on a query.
pub fn theme_resolved(
    cwd: &Path,
    osc_light: Option<bool>,
) -> (
    crate::theme::Theme,
    Option<crate::keys::KeymapWarning>,
    bool,
) {
    // The user's own themes resolve by name here, and their parse problems
    // ride the same notice even when no config key names one: a theme the
    // picker will list must not fail silently.
    let (user, mut user_warns) = user_themes(cwd);
    let resolved = match mux_str(cwd, "theme").as_deref() {
        // An empty value is "no preference", the same as the unset key: it
        // rides the light-background ladder instead of pinning the dark
        // default.
        Some(name) if !name.trim().is_empty() => {
            let (t, w) = crate::theme::Theme::from_name_in(name, &user);
            (t, w, false)
        }
        _ => {
            let env = std::env::var("COLORFGBG").ok();
            let light = osc_light.unwrap_or_else(|| colorfgbg_is_light(env.as_deref()));
            (crate::theme::Theme::default_for(light), None, true)
        }
    };
    let (t, warn, inferred) = resolved;
    let (t, warn) = theme_role_overrides(cwd, (t, warn));
    if let Some(w) = warn {
        user_warns.push(w);
    }
    (t, join_warnings(user_warns), inferred)
}

/// The user's own themes: the import's theme folder, then config
/// `[mux.themes.<name>]` tables materialized through the same file ladder
/// the keymap walks (`$FNO_CONFIG` sole, else project roots over the global
/// file, a higher layer wins per role key - the Python loader's deep-merge,
/// mirrored). The folder sits below every config layer, so a hand-written
/// table tunes an imported theme one role at a time. Built-ins win name
/// collisions, so a user theme can never shadow a shipped one. `inherit`
/// names a built-in to start from (default `footnote-superscript`); every
/// other key is a Theme role in the sideline color vocabulary, and a value
/// the reader cannot parse is reported, never silently ignored. File-level
/// problems (bad TOML, unreadable file) stay the keymap reader's warnings -
/// it reads these same files and already reports them once.
pub fn user_themes(
    cwd: &Path,
) -> (
    Vec<(String, crate::theme::Theme)>,
    Vec<crate::keys::KeymapWarning>,
) {
    let mut layers: Vec<PathBuf> = theme_folder_files();
    layers.extend(match non_empty_env("FNO_CONFIG") {
        Some(explicit) => vec![PathBuf::from(explicit)],
        None => {
            let global = global_config_toml();
            global
                .into_iter()
                .chain(
                    config_roots(cwd)
                        .into_iter()
                        .rev()
                        .map(|r| r.join(".fno/config.toml")),
                )
                .collect()
        }
    });
    let merged = merge_theme_layers(layers.iter().map(|p| themes_from_file(p)));
    let mut themes: Vec<(String, crate::theme::Theme)> = Vec::new();
    let mut warnings: Vec<crate::keys::KeymapWarning> = Vec::new();
    for (name, spec) in &merged {
        // A blank key (`[mux.themes.""]`) materializes a theme whose name
        // matches nothing the picker can label - report it, never quietly
        // drop it.
        if name.trim().is_empty() {
            warnings.push(crate::keys::KeymapWarning(
                "mux.themes.\"\": a theme name is required; ignored".to_string(),
            ));
            continue;
        }
        let (t, mut w) = materialize_user_theme(name, spec);
        themes.push((name.clone(), t));
        warnings.append(&mut w);
    }
    // TOML tables iterate in an arbitrary order; a stable list is a picker
    // that does not reshuffle between opens.
    themes.sort_by(|a, b| a.0.cmp(&b.0));
    (themes, warnings)
}

/// One config file's `[mux.themes.<name>]` as `(name, [(key, value)])`. A
/// non-string role value is reported here (it is a THEME problem, not a
/// file problem).
fn themes_from_file(path: &Path) -> Vec<(String, Vec<(String, String)>)> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    themes_from_str(&content)
}

/// The `[mux.themes.<name>]` tables of one file's TEXT, the same shape
/// [`themes_from_file`] returns. The theme importer parses fetched text
/// through this reader, so a preview resolves through the exact code the
/// reader runs.
pub(crate) fn themes_from_str(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(themes) = table
        .get("mux")
        .and_then(|m| m.as_table())
        .and_then(|m| m.get("themes"))
        .and_then(|t| t.as_table())
    else {
        return Vec::new();
    };
    themes
        .iter()
        .filter_map(|(name, v)| {
            let spec = v.as_table()?;
            Some((
                name.clone(),
                spec.iter()
                    .map(|(k, v)| match v.as_str() {
                        Some(s) => (k.clone(), s.to_string()),
                        // A non-string (e.g. `base = 3`) rides as its TOML
                        // display so the materialize warning names what the
                        // operator actually wrote.
                        None => (k.clone(), v.to_string()),
                    })
                    .collect::<Vec<_>>(),
            ))
        })
        .collect()
}

/// The imported-theme folder: `<state root>/mux/themes`. The import saves
/// here and [`user_themes`] reads it as the lowest layer. `None` in test
/// builds without an override: `mux_sidecar_root` has no test twin, so a
/// test that wants the folder pins it through [`set_themes_dir_for_test`].
pub(crate) fn themes_dir() -> Option<PathBuf> {
    #[cfg(not(test))]
    {
        Some(crate::proto::mux_sidecar_root().join("mux").join("themes"))
    }
    #[cfg(test)]
    TEST_THEMES_DIR.with(|c| c.borrow().clone())
}

#[cfg(test)]
thread_local! {
    static TEST_THEMES_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_themes_dir_for_test(dir: Option<PathBuf>) {
    TEST_THEMES_DIR.with(|c| *c.borrow_mut() = dir);
}

/// The folder's `*.toml` files, sorted by name: one layer per file, lowest
/// precedence. A missing folder adds no layer; an unreadable file stays
/// silent, the same posture as a bad config file.
pub(crate) fn theme_folder_files() -> Vec<PathBuf> {
    let Some(dir) = themes_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "toml"))
        .collect();
    files.sort();
    files
}

/// Collapse theme layers, lowest precedence first, one (theme, role) pair at
/// a time - the same shape as [`merge_key_layers`], keyed by theme name.
fn merge_theme_layers(
    layers: impl Iterator<Item = Vec<(String, Vec<(String, String)>)>>,
) -> Vec<(String, Vec<(String, String)>)> {
    let mut merged: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for layer in layers {
        for (name, spec) in layer {
            match merged.iter_mut().find(|(n, _)| *n == name) {
                Some((_, held)) => {
                    for (k, v) in spec {
                        held.retain(|(hk, _)| *hk != k);
                        held.push((k, v));
                    }
                }
                None => merged.push((name, spec)),
            }
        }
    }
    merged
}

/// Build one user theme from its merged `(role, value)` spec. The name and
/// the parent's palette identity are interned with `Box::leak`: `Theme.name`
/// is `&'static str`, and a config read is attach-rate, so the ceiling is
/// bytes per distinct theme name per attach, not per render.
pub(crate) fn materialize_user_theme(
    name: &str,
    spec: &[(String, String)],
) -> (crate::theme::Theme, Vec<crate::keys::KeymapWarning>) {
    let mut warnings: Vec<crate::keys::KeymapWarning> = Vec::new();
    let trimmed = name.trim();
    let inherit = spec
        .iter()
        .find(|(k, _)| k == "inherit")
        .map(|(_, v)| v.trim().to_string());
    let (mut t, parent_name) = match inherit.as_deref() {
        None => (
            crate::theme::Theme::from_name("footnote-superscript").0,
            "footnote-superscript",
        ),
        Some(b) => match crate::theme::Theme::from_name(b) {
            (t, None) => (t, t.name),
            (_, Some(w)) => {
                warnings.push(crate::keys::KeymapWarning(format!(
                    "mux.themes.{trimmed}.inherit: {}",
                    w.0
                )));
                let t = crate::theme::Theme::from_name("footnote-superscript").0;
                (t, t.name)
            }
        },
    };
    for (key, raw) in spec {
        if key == "inherit" {
            continue;
        }
        let Some(color) = parse_override_color(raw) else {
            warnings.push(crate::keys::KeymapWarning(format!(
                "mux.themes.{trimmed}.{key} {raw:?} is not #rrggbb, indexed(<n>), or an ANSI-16 name; ignored"
            )));
            continue;
        };
        match key.as_str() {
            "base" => t.base = color,
            "stamp" => t.stamp = color,
            "border" => t.border = color,
            "title" => t.title = color,
            "brand" => t.brand = color,
            "needs_you" => t.needs_you = color,
            "sel" => t.sel = color,
            "dim" => t.dim = color,
            "chip" => t.chip = color,
            other => warnings.push(crate::keys::KeymapWarning(format!(
                "mux.themes.{trimmed}.{other}: not a theme role; ignored"
            ))),
        }
    }
    t.name = Box::leak(trimmed.to_string().into_boxed_str());
    t.inherit_from = parent_name;
    (t, warnings)
}

fn join_warnings(warnings: Vec<crate::keys::KeymapWarning>) -> Option<crate::keys::KeymapWarning> {
    match warnings.len() {
        0 => None,
        1 => warnings.into_iter().next(),
        _ => Some(crate::keys::KeymapWarning(
            warnings
                .into_iter()
                .map(|w| w.0)
                .collect::<Vec<_>>()
                .join("; "),
        )),
    }
}

/// Whether `COLORFGBG` reports a light terminal background. The rxvt
/// convention every terminal that sets the var follows: `fg;bg`, and a bg of
/// 7 or 15 is white. Absent or unparseable means "no signal" -> dark.
fn colorfgbg_is_light(v: Option<&str>) -> bool {
    matches!(
        v.and_then(|s| s.split(';').next_back())
            .and_then(|b| b.parse::<u8>().ok()),
        Some(7) | Some(15)
    )
}

/// The OSC 11 background query: the escape sequence and the answer windows.
/// A quarter second covers every emulator that answers at all; the second,
/// shorter window retries for a terminal that was still cold; the drain
/// discards a LATE reply so it never echoes or leaks into the run loop.
const OSC11_QUERY: &[u8] = b"\x1b]11;?\x1b\\";
const OSC11_WINDOW_MS: [u64; 2] = [250, 150];
const OSC11_DRAIN_MS: u64 = 250;

/// What one client-start ground probe produced: the light verdict (`None`
/// falls through to the `COLORFGBG` ladder) and every byte the exchange
/// consumed that was not part of the reply - keystrokes typed while the
/// windows were open, a reply that never finished, a late reply's tail.
/// The client feeds the passthrough back into its own input path in order,
/// so nothing a user types during startup is lost.
#[cfg(unix)]
pub(crate) struct Osc11Probe {
    pub(crate) light: Option<bool>,
    pub(crate) passthrough: Vec<u8>,
}

/// Ask the outer terminal its background color (OSC 11) and report whether
/// that color is light. The controlling terminal is asked directly: writing
/// the query and reading the reply on one handle keeps the exchange out of
/// the client's own stdin framing. The exchange consumes ONLY bytes shaped
/// like the reply (`ESC ] 1 1 ;` ... BEL or ST); every other byte read along
/// the way - a user's keystroke, a partial reply - comes back as
/// [`Osc11Probe::passthrough`] in order. `light` is `None` when there is no
/// tty, the write fails, or no reply lands inside the bounded windows -
/// every one of those falls through to the `COLORFGBG` ladder. Client-start
/// only; the server's spawn path resolves themes without a terminal and
/// never asks.
#[cfg(unix)]
pub(crate) fn osc11_background_is_light() -> Osc11Probe {
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        // A typed-ahead byte races the exchange: the reads below must never
        // block on a line the kernel will not hand over.
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/tty")
    {
        Ok(tty) => {
            let (reply, passthrough) = osc11_reply(&tty);
            let light = reply.and_then(|r| parse_osc11_rgb(&r).map(rgb_is_light));
            Osc11Probe { light, passthrough }
        }
        Err(_) => Osc11Probe {
            light: None,
            passthrough: Vec::new(),
        },
    }
}

/// Windows has no `/dev/tty`; the `COLORFGBG` ladder decides there.
#[cfg(not(unix))]
pub(crate) fn osc11_background_is_light() -> Osc11Probe {
    Osc11Probe {
        light: None,
        passthrough: Vec::new(),
    }
}

/// Send [`OSC11_QUERY`] and collect ONLY the reply bytes - the sequence
/// `ESC ] 1 1 ;` ... terminated by BEL or ST. Every other byte read along
/// the way (a keystroke typed during the windows, a reply that never
/// finishes) passes through to the caller in order, so the client can feed
/// it back to the run loop and nothing a user types at startup is lost.
/// The query goes out at the top of every window whose reply buffer is
/// still empty: the first window asks, and a window that ends without a
/// terminator asks again - a terminal that is still cold when queried
/// answers LATE. The line discipline is switched raw on the query handle
/// itself for the whole exchange, because a canonical tty holds an
/// ESC-terminated reply until a newline. Bounded by the windows and the
/// drain; on timeout the reply is `None` and the ladder falls through to
/// `COLORFGBG`.
#[cfg(unix)]
fn osc11_reply(mut tty: &std::fs::File) -> (Option<Vec<u8>>, Vec<u8>) {
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;
    use std::time::{Duration, Instant};

    const PREFIX: [u8; 5] = [0x1b, b']', b'1', b'1', b';'];
    let fd = tty.as_raw_fd();
    // A keystroke typed before the exchange - an UNTERMINATED canonical line
    // above all - wedges the macOS line discipline on the ICANON-to-raw
    // transition: poll keeps reporting readiness and the raw read blocks on
    // a line that will never complete, for every later reader too. Skip the
    // whole exchange when anything is already queued; the typed bytes stay
    // untouched and the COLORFGBG ladder decides the ground.
    let mut pending: libc::c_int = 0;
    if unsafe { libc::ioctl(fd, libc::FIONREAD, &mut pending) } == 0 && pending > 0 {
        return (None, Vec::new());
    }
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    let had_state = unsafe { libc::tcgetattr(fd, &mut saved) } == 0;
    let mut toggled = false;
    if had_state {
        let was_raw = saved.c_lflag & libc::ICANON == 0 && saved.c_lflag & libc::ECHO == 0;
        if !was_raw {
            let mut raw = saved;
            unsafe { libc::cfmakeraw(&mut raw) };
            toggled = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } == 0;
        }
    }
    let mut reply: Option<Vec<u8>> = None;
    let mut passthrough = Vec::new();
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    // How many PREFIX bytes the buffer has confirmed; 5 means the payload
    // after `11;` is being collected. `dead` stops reply matching once a
    // consumed byte broke the shape: everything after it is passthrough.
    let mut matched = 0usize;
    let mut st_pending = false;
    let mut dead = false;
    let [first_window, second_window] = OSC11_WINDOW_MS;
    'collect: for window_ms in [first_window, second_window] {
        if buf.is_empty() && matched == 0 && !dead {
            if tty
                .write_all(OSC11_QUERY)
                .and_then(|_| tty.flush())
                .is_err()
            {
                break;
            }
        }
        let deadline = Instant::now() + Duration::from_millis(window_ms);
        while buf.len() < 96 && Instant::now() < deadline {
            let mut pfd = libc::pollfd {
                fd: tty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i32;
            let ready = unsafe { libc::poll(&mut pfd, 1, left.max(1)) };
            if ready < 0 {
                // The attach startup is signal-storm territory (the server
                // resizes the pane while the client is coming up); an
                // interrupted poll says nothing about the tty.
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    break 'collect;
                }
                continue;
            }
            if ready == 0 {
                continue;
            }
            // A readiness bit without POLLIN (a macOS pty quirk) still
            // answers the read; the read's own result is the truth. The fd
            // is nonblocking, so a WouldBlock here is the ready bit lying -
            // poll again rather than ending the exchange.
            match tty.read(&mut byte) {
                Ok(1) => {}
                Ok(_) => break 'collect,
                Err(e)
                    if e.kind() == std::io::ErrorKind::Interrupted
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue
                }
                Err(_) => break 'collect,
            }
            let b = byte[0];
            if reply.is_some() || dead {
                passthrough.push(b);
                continue;
            }
            if matched < PREFIX.len() {
                if Some(&b) == PREFIX.get(matched) {
                    matched += 1;
                    buf.push(b);
                    continue;
                }
                // Not the reply's shape: the bytes read so far were
                // something else - hand them all back, in order.
                dead = true;
                passthrough.extend_from_slice(&buf);
                passthrough.push(b);
                buf.clear();
                continue;
            }
            if st_pending {
                if b == b'\\' {
                    buf.push(b);
                    reply = Some(std::mem::take(&mut buf));
                    continue;
                }
                dead = true;
                passthrough.extend_from_slice(&buf);
                passthrough.push(b);
                buf.clear();
                continue;
            }
            if b == 0x07 {
                buf.push(b);
                reply = Some(std::mem::take(&mut buf));
                continue;
            }
            if b == 0x1b {
                st_pending = true;
                buf.push(b);
                continue;
            }
            buf.push(b);
        }
        if reply.is_some() {
            break;
        }
        // Window expired without a complete reply: the bytes read so far
        // are not the terminal's answer - pass them back, in order.
        passthrough.extend_from_slice(&buf);
        buf.clear();
        matched = 0;
        st_pending = false;
    }
    if reply.is_none() {
        // No answer: hold raw one beat and drain, so a LATE reply can still
        // land here; the drain passes through what it reads, in order.
        let deadline = Instant::now() + Duration::from_millis(OSC11_DRAIN_MS);
        while Instant::now() < deadline {
            let mut pfd = libc::pollfd {
                fd: tty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i32;
            let ready = unsafe { libc::poll(&mut pfd, 1, left.max(1)) };
            if ready <= 0 {
                continue;
            }
            if let Ok(1) = tty.read(&mut byte) {
                // Drain bytes cannot be re-split honestly once the windows
                // gave up: they ride the passthrough as-is.
                passthrough.push(byte[0]);
            }
        }
    }
    if toggled {
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
    }
    (reply, passthrough)
}

/// Parse an OSC 11 reply into an sRGB triple. Accepts `rgb:` and `rgba:`
/// with one to four hex digits per channel (XParseColor scaling; an alpha
/// channel is read and ignored), a BEL- or ST-terminated payload, and
/// leading bytes a terminal prefixed. Anything else is `None`.
pub(crate) fn parse_osc11_rgb(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let pos = text.find("11;")?;
    let body = text[pos + 3..]
        .trim_end_matches(['\u{7}', '\\'])
        .trim_end_matches('\u{1b}');
    let channels = body
        .strip_prefix("rgba:")
        .or_else(|| body.strip_prefix("rgb:"))?;
    let mut parts = channels.split('/');
    let mut channel = || {
        let hex = parts.next()?.trim();
        if hex.is_empty() || hex.len() > 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let max = (1u32 << (4 * hex.len())) - 1;
        let v = u32::from_str_radix(hex, 16).ok()?;
        Some(((v * 255) / max) as u8)
    };
    let r = channel()?;
    let g = channel()?;
    let b = channel()?;
    let _alpha = channel();
    Some((r, g, b))
}

/// WCAG relative luminance over 0.5 reads as a light ground - the same
/// threshold the Ghostty importer applies to a background color.
pub(crate) fn rgb_is_light(rgb: (u8, u8, u8)) -> bool {
    crate::frame_html::luminance(rgb) > 0.5
}

/// Parse one theme-role override value: the sideline palette's color
/// vocabulary (`#rrggbb`, an ANSI-16 name, or `indexed(<n>)`), so an
/// operator writes the same forms the sideline already accepts, plus
/// `default`: the terminal's own text color, so a border follows the
/// emulator palette (white on a dark ground, black on paper) under any
/// theme.
fn parse_override_color(s: &str) -> Option<crate::proto::Color> {
    if s.trim().eq_ignore_ascii_case("default") {
        return Some(crate::proto::Color::Default);
    }
    crate::sideline_color::parse_color(s)
}

/// Fold the `mux.theme.brand` / `mux.theme.needs_you` / `mux.theme.border`
/// role overrides into `t`: the three roles are config's to pin under ANY
/// theme - brand recolors selection, the active tab and the interaction
/// accents; needs_you recolors the waiting-on-you accent; border recolors
/// every border at once (the pane frame and the modal/popover borders,
/// which default to the theme's brand). Every role also takes `default`:
/// that role pins to the terminal's own text color. The tab-bar mark's
/// stamp takes NO override - the mark keeps its theme's own label. In TOML
/// the keys are quoted dotted keys inside `[mux]` (`"theme.border" =
/// "#ff3434"`), which coexists with the scalar `theme` name. An
/// unparseable value is reported, never silently ignored (the keymap
/// notice channel).
/// Injectable so tests never touch process env.
fn apply_overrides_to(
    t: &mut crate::theme::Theme,
    brand: Option<&str>,
    needs_you: Option<&str>,
    border: Option<&str>,
) -> Option<crate::keys::KeymapWarning> {
    let mut bad: Vec<String> = Vec::new();
    for (raw, role) in [
        (brand, "brand"),
        (needs_you, "needs_you"),
        (border, "border"),
    ] {
        let Some(raw) = raw else { continue };
        match parse_override_color(raw) {
            Some(c) if role == "brand" => t.brand = c,
            Some(c) if role == "border" => t.border = c,
            Some(c) => t.needs_you = c,
            None => bad.push(format!(
                "mux.theme.{role} {raw:?} is not #rrggbb, indexed(<n>), an ANSI-16 name, or default; ignored"
            )),
        }
    }
    (!bad.is_empty()).then(|| crate::keys::KeymapWarning(bad.join("; ")))
}

/// Read the role overrides through the config ladder and apply them to a
/// resolved theme. The one fold both the startup latch and the settings
/// modal's in-memory swap ride, so an override survives a theme switch.
pub fn theme_role_overrides(
    cwd: &Path,
    (mut t, warn): (crate::theme::Theme, Option<crate::keys::KeymapWarning>),
) -> (crate::theme::Theme, Option<crate::keys::KeymapWarning>) {
    let brand = mux_str(cwd, "theme.brand");
    let needs_you = mux_str(cwd, "theme.needs_you");
    let border = mux_str(cwd, "theme.border");
    let override_warn = apply_overrides_to(
        &mut t,
        brand.as_deref(),
        needs_you.as_deref(),
        border.as_deref(),
    );
    let warn = match (warn, override_warn) {
        (Some(a), Some(b)) => Some(crate::keys::KeymapWarning(format!("{}; {}", a.0, b.0))),
        (Some(a), None) => Some(a),
        (None, b) => b,
    };
    (t, warn)
}

#[cfg(test)]
mod colorfgbg_tests {}

#[cfg(test)]
mod theme_role_override_tests {
    use super::{apply_overrides_to, parse_override_color};
    use crate::proto::Color;
    use crate::theme::{cell_style, Role, Theme};

    #[test]
    fn theme_override_rows() {
        assert_eq!(
            parse_override_color("#ff3434"),
            Some(Color::Rgb(0xff, 0x34, 0x34))
        );
        // The sideline names resolve, trimmed and case-insensitive.
        assert_eq!(parse_override_color(" RED "), Some(Color::Indexed(1)));
        assert_eq!(parse_override_color("indexed(8)"), Some(Color::Indexed(8)));
        // `default` names the terminal's own text color: Color::Default.
        assert_eq!(parse_override_color("default"), Some(Color::Default));
        assert_eq!(parse_override_color(" DEFAULT "), Some(Color::Default));
        assert_eq!(parse_override_color("#f34"), None);
        assert_eq!(parse_override_color("#zzzzzz"), None);
        assert_eq!(parse_override_color("ff3434"), None, "hex needs its #");
        assert_eq!(parse_override_color(""), None);

        for name in crate::theme::THEME_NAMES {
            let (mut t, _) = Theme::from_name(name);
            let (stamp, sel) = (t.stamp, t.sel);
            let warn =
                apply_overrides_to(&mut t, Some("#123456"), Some("#abcdef"), Some("#654321"));
            assert!(warn.is_none(), "{name}");
            assert_eq!(t.brand, Color::Rgb(0x12, 0x34, 0x56), "{name}");
            assert_eq!(t.needs_you, Color::Rgb(0xab, 0xcd, 0xef), "{name}");
            assert_eq!(t.border, Color::Rgb(0x65, 0x43, 0x21), "{name}");
            assert_eq!(t.stamp, stamp, "{name}: the mark takes no override");
            assert_eq!(t.sel, sel, "{name}: only the overridden roles move");
        }

        let (mut t, _) = Theme::from_name("terminal");
        let warn = apply_overrides_to(&mut t, Some("notacolor"), None, None)
            .expect("a bad value must warn");
        assert!(warn.0.contains("mux.theme.brand"), "{warn:?}");
        assert!(warn.0.contains("notacolor"), "{warn:?}");
        // The untouched role keeps its theme value.
        assert_eq!(t.brand, Color::Indexed(3));

        // AC4-OVERRIDE: the border key recolors modal borders AND the focused
        // pane frame at once, because both read t.border. `default` resolves
        // to Color::Default, the terminal's own text color, so the border
        // follows the emulator palette (white on a dark ground, black on
        // paper) under EVERY theme.
        for value in ["#112233", "default"] {
            for name in crate::theme::THEME_NAMES {
                let (mut t, _) = Theme::from_name(name);
                apply_overrides_to(&mut t, None, None, Some(value));
                assert_eq!(
                    t.border,
                    parse_override_color(value).unwrap(),
                    "{name} {value}"
                );
                assert_eq!(cell_style(Role::Border, &t).0, t.border, "{name}");
            }
        }
    }
}

/// The key layer from `config.mux.prefix` + `[mux.keys]`, plus every entry the
/// resolver had to refuse. Read here because this module owns the `fno` crate's
/// `config.mux.*` reader; the parsing and collision rules live in
/// [`crate::keys::resolve_keymap`], which is pure.
pub fn keymap(cwd: &Path) -> (crate::keys::Keymap, Vec<crate::keys::KeymapWarning>) {
    let prefix = mux_str(cwd, "prefix");
    let (entries, preset, read_warnings) = keybinding_rows(cwd);
    crate::keybindings_file::set_active_preset(preset.as_deref());
    let (entries, preset_warnings) = crate::keys::with_preset(preset.as_deref(), entries);
    let (map, mut warnings) = crate::keys::resolve_keymap(prefix.as_deref(), &entries);
    warnings.extend(preset_warnings);
    // Read-time problems first: a file that would not parse explains every
    // rebind that is missing, so it outranks any one refused entry.
    for w in read_warnings.into_iter().rev() {
        warnings.insert(0, w);
    }
    if let Some(w) = unreadable_explicit_config() {
        warnings.insert(0, w);
    }
    (map, warnings)
}

/// Every file [`keymap`] may read, for the client's change poll: the pinned
/// or ladder config files that carry `mux.prefix` and the legacy key table,
/// and `keybindings.json`.
pub(crate) fn keymap_sources(cwd: &Path) -> Vec<PathBuf> {
    let configs: Vec<PathBuf> = match non_empty_env_os("FNO_CONFIG") {
        Some(explicit) => vec![PathBuf::from(explicit)],
        None => config_roots(cwd)
            .into_iter()
            .map(|r| r.join(".fno/config.toml"))
            .chain(global_config_toml())
            .collect(),
    };
    configs
        .into_iter()
        .chain(crate::keybindings_file::path())
        .collect()
}

/// The key rows and preset the mux runs on, plus what stopped the reader.
///
/// `keybindings.json` wins whenever it exists. The retired `[mux.keys]` and
/// `mux.preset` in config.toml are read only when it does not: they move into
/// a new `keybindings.json` once, and after that a leftover copy is ignored
/// with a notice naming the file to edit instead.
fn keybinding_rows(
    cwd: &Path,
) -> (
    Vec<(String, String)>,
    Option<String>,
    Vec<crate::keys::KeymapWarning>,
) {
    use crate::keybindings_file as kb;
    let legacy = |cwd: &Path| {
        let (rows, warnings) = mux_keys_table(cwd);
        (rows, mux_str(cwd, "preset"), warnings)
    };
    let Some(path) = kb::path() else {
        return legacy(cwd);
    };
    match kb::load(&path) {
        Ok(Some(loaded)) => {
            let (old_rows, old_preset, _) = legacy(cwd);
            let mut warnings = loaded.warnings;
            if !old_rows.is_empty() || old_preset.is_some() {
                warnings.push(crate::keys::KeymapWarning(format!(
                    "config.toml mux.keys and mux.preset are retired; edit {}",
                    path.display()
                )));
            }
            let rows = kb::drop_noops(loaded.preset.as_deref(), loaded.rows);
            (rows, loaded.preset, warnings)
        }
        Ok(None) => {
            let (rows, preset, mut warnings) = legacy(cwd);
            // A pinned `$FNO_CONFIG` is a one-off file, not the user's own
            // settings: read it, but never move it into the global file.
            if (rows.is_empty() && preset.is_none()) || non_empty_env("FNO_CONFIG").is_some() {
                return (rows, preset, warnings);
            }
            // Read once, moved, retired: the file now holds what config.toml
            // held, so the next launch reads the file and this branch is gone.
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, kb::sparse(preset.as_deref(), &rows)));
            warnings.push(crate::keys::KeymapWarning(match written {
                Ok(()) => format!(
                    "moved mux.keys and mux.preset to {}; delete them from config.toml",
                    path.display()
                ),
                Err(e) => format!(
                    "cannot move mux.keys to {} ({e}); read from config.toml",
                    path.display()
                ),
            }));
            (rows, preset, warnings)
        }
        Err(w) => (Vec::new(), None, vec![w]),
    }
}

/// The file the settings key page edits: `keybindings.json`, with a starter
/// written first when none exists. Falls back to the checkout's
/// `.fno/config.toml` only when no global location resolves.
pub(crate) fn keys_file_path(cwd: &Path) -> PathBuf {
    let preset = mux_str(cwd, "preset");
    match crate::keybindings_file::ensure_starter(preset.as_deref()) {
        Ok(path) => path,
        Err(_) => project_root(cwd).join(".fno").join("config.toml"),
    }
}

/// A warning when `$FNO_CONFIG` names a file this reader cannot parse.
///
/// The Python loader reads an explicitly pinned file AS-IS and parses YAML by
/// suffix (`config_io::_load_raw`), while every Rust reader here is TOML-only.
/// So a `.yaml` pin leaves `fno config` showing values the mux never sees.
///
/// TOML-only is the settled convention rather than an oversight
/// (`fno_agent::agents_config` documents the same choice and warns from
/// `warn_once_if_yaml`), so this matches it instead of adding a YAML parser and
/// a third way to read one file. It says so LOUDER than its sibling, though: a
/// stderr line is invisible under a TUI that is about to take the terminal, and
/// the mux has a notice surface, so the refusal rides the same channel as a
/// refused rebind. Silence is the failure being fixed.
fn unreadable_explicit_config() -> Option<crate::keys::KeymapWarning> {
    warn_if_not_toml(Path::new(&non_empty_env("FNO_CONFIG")?))
}

/// The suffix rule, split from the env read so it is testable without mutating
/// a variable the whole process shares.
///
/// A file with NO extension is left alone: Python would parse it as YAML, but a
/// `.toml`-less pin is more likely a deliberate path than a mistake, and a
/// warning that cries wolf on every run teaches operators to ignore the channel
/// this whole notice depends on.
fn warn_if_not_toml(path: &Path) -> Option<crate::keys::KeymapWarning> {
    let ext = path.extension().and_then(|e| e.to_str())?;
    // Meaning first, path last, and the meaning fits 38 columns exactly. The
    // notice strip clips from the right on a 40-column terminal, which is the
    // supported minimum, so a path-first message rendered there as a truncated
    // path and nothing else: technically a warning, practically silence.
    (!ext.eq_ignore_ascii_case("toml")).then(|| {
        crate::keys::KeymapWarning(format!(
            "keys on defaults: $FNO_CONFIG not TOML ({})",
            path.display()
        ))
    })
}

/// `[mux.keys]` as raw `(action, spec)` pairs, MERGED action-by-action across
/// the precedence chain, lowest first.
///
/// Not first-table-wins: the Python loader deep-merges nested tables key by key
/// (`config_io::_deep_merge`) and `mux_str` above falls through per scalar key,
/// so a project table naming one action used to reset every global rebind.
/// Sorted so a warning list is stable rather than following TOML map order.
/// Nothing here drops an entry quietly. A value the reader cannot use and a file
/// it cannot parse both leave with a warning, because "your key did nothing and
/// nothing said why" is the failure the whole notice channel exists to end - the
/// same one a refused rebind, a YAML pin and a clipped notice each produced.
fn mux_keys_table(cwd: &Path) -> (Vec<(String, String)>, Vec<crate::keys::KeymapWarning>) {
    let mut warnings: Vec<crate::keys::KeymapWarning> = Vec::new();
    let mut read = |path: &Path| -> Vec<(String, String)> {
        let (entries, mut found) = read_layer(path);
        warnings.append(&mut found);
        entries
    };
    // `$FNO_CONFIG` is the SOLE candidate when set, mirroring the Python loader.
    let layers: Vec<PathBuf> = match non_empty_env("FNO_CONFIG") {
        Some(explicit) => vec![PathBuf::from(explicit)],
        None => {
            // The one spelling of the global config.toml location, shared
            // with the state-root resolver, so the keymap layer and the mux
            // root can never read different global files.
            let global = global_config_toml();
            // Lowest precedence first: global, then canonical, then this
            // checkout on top - `config_roots` is highest-first, so it reverses.
            global
                .into_iter()
                .chain(
                    config_roots(cwd)
                        .into_iter()
                        .rev()
                        .map(|r| r.join(".fno/config.toml")),
                )
                .collect()
        }
    };
    let merged = merge_key_layers(layers.iter().map(|p| read(p)));
    (merged, warnings)
}

/// One config layer: its `[mux.keys]`, plus everything about it that stopped
/// the reader.
///
/// Only `NotFound` is absence. Every other read error - permissions, invalid
/// UTF-8, an I/O fault - means a file the operator DOES have and the mux cannot
/// use, and collapsing those into "no config here" is the same silent drop as
/// discarding a value the resolver should have refused. `mux_str` reads these
/// same paths for the prefix and the other knobs, so one warning per file
/// covers both rather than firing once per key.
fn read_layer(path: &Path) -> (Vec<(String, String)>, Vec<crate::keys::KeymapWarning>) {
    match std::fs::read_to_string(path) {
        Ok(content) => keys_from_toml(path, &content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
        Err(e) => (
            Vec::new(),
            vec![crate::keys::KeymapWarning(format!(
                "keys on defaults: cannot read {} ({e})",
                path.display()
            ))],
        ),
    }
}

/// One config file's `[mux.keys]`, plus everything it could not use.
///
/// Split from the file read so both refusals are testable without a scratch
/// directory or a process-wide variable.
fn keys_from_toml(
    path: &Path,
    content: &str,
) -> (Vec<(String, String)>, Vec<crate::keys::KeymapWarning>) {
    let mut warnings = Vec::new();
    let Ok(table) = content.parse::<toml::Table>() else {
        // Python logs on a parse failure for exactly this reason. The mux says
        // it on screen instead, because a malformed file defaults EVERY key and
        // an operator staring at a dead keyboard has nowhere else to look.
        warnings.push(crate::keys::KeymapWarning(format!(
            "keys on defaults: bad TOML in {}",
            path.display()
        )));
        return (Vec::new(), warnings);
    };
    let Some(keys) = table
        .get("mux")
        .and_then(|m| m.as_table())
        .and_then(|m| m.get("keys"))
        .and_then(|k| k.as_table())
    else {
        return (Vec::new(), warnings);
    };
    let entries = keys
        .iter()
        .filter_map(|(k, v)| match v.as_str() {
            Some(s) => Some((k.clone(), s.to_string())),
            None => {
                // `detach = 3` parses as valid TOML and is not a key. Dropping
                // it at this boundary robbed the resolver of the chance to
                // refuse it, so the entry vanished with nothing said.
                warnings.push(crate::keys::KeymapWarning(format!(
                    "config.mux.keys.{k}: needs a quoted key, not {v}"
                )));
                None
            }
        })
        .collect();
    (entries, warnings)
}

/// Collapse `[mux.keys]` layers, lowest precedence first, one action at a time.
///
/// Action ids are folded HERE rather than left to the resolver, even though
/// [`crate::keys::resolve_keymap`] folds them too. Deduplicating on the raw id
/// while the resolver dedupes on the folded one lets `Detach` and `detach` both
/// survive the merge; sorting then hands the resolver the LOWER layer last, and
/// its own last-wins rule silently reverses precedence. Two dedupe keys for one
/// identity is the whole bug, so there is one key and it lives here.
///
/// Split out from its file reads because the precedence rule is worth a test
/// that does not mutate `$HOME` out from under every other thread.
fn merge_key_layers(layers: impl Iterator<Item = Vec<(String, String)>>) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = Vec::new();
    for layer in layers {
        for (action, spec) in layer {
            let action = action.trim().to_ascii_lowercase();
            merged.retain(|(a, _)| *a != action);
            merged.push((action, spec));
        }
    }
    merged.sort();
    merged
}

/// A `config.mux.<key>` boolean with a fail-open default. The four readers above
/// are one line each now; the coercion lives in one place.
fn mux_bool(cwd: &Path, key: &str, default: bool) -> bool {
    mux_str(cwd, key)
        .and_then(|v| parse_bool(&v))
        .unwrap_or(default)
}

/// A `config.<section>.<key>` boolean with a fail-open default - the same
/// coercion as [`mux_bool`] for a non-mux section (`resource_meter`).
pub(crate) fn section_bool(cwd: &Path, section: &str, key: &str, default: bool) -> bool {
    config_str(cwd, section, key)
        .and_then(|v| parse_bool(&v))
        .unwrap_or(default)
}

/// `config.mux.attach_digest_threshold_min` (default 10) as seconds.
pub fn threshold_secs(cwd: &Path) -> u64 {
    mux_str(cwd, "attach_digest_threshold_min")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_THRESHOLD_MIN)
        // saturating: an absurd configured minutes value must not overflow.
        .saturating_mul(60)
}
/// `config.mux.wheel_lines` (default 1, clamped 1..=50): lines one wheel
/// notch scrolls a mux-interpreted pane. ONE by default because the host
/// terminal already accumulated the trackpad into whole notches - a notch
/// here IS one cell of finger travel. A wheel-mouse operator wanting the
/// classic 3-notch step sets the key; SGR cannot tell a detent from a
/// trackpad cell so the code does not guess.
pub fn wheel_lines(cwd: &Path) -> i32 {
    wheel_lines_from(mux_str(cwd, "wheel_lines"))
}

fn wheel_lines_from(v: Option<String>) -> i32 {
    v.and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(1)
        .clamp(1, 50)
}

/// `config.mux.wheel_passthrough_rate` (default 3, clamped 1..=100): wheel
/// ticks forwarded per 100ms window to a mouse-owning pane's PTY. A
/// deliberate notch stream (a few ticks/s) never gates; only the trackpad
/// flood the budget clips. The v118 default dropped from the fixed 12: on a
/// Claude Code / Codex pane the app multiplies each forwarded tick, so a
/// flick read "too big, too fast".
pub fn wheel_passthrough_rate(cwd: &Path) -> u32 {
    mux_str(cwd, "wheel_passthrough_rate")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(3)
        .clamp(1, 100)
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// Where the project config layer lives: the repo root, NOT the launch cwd.
///
/// `fno mux` is routinely launched from a subdirectory, and `<repo>/sub/.fno/`
/// does not exist, so anchoring the project layer on cwd reads no project
/// config at all and falls silently through to global. The Python loader
/// anchors the same layer to the git toplevel for exactly this reason
/// (`fno.config._settings_yaml_locations`, "not cwd, so running `fno` from a
/// subdirectory still finds it"), and these direct Rust readers exist precisely
/// because the interactive mux never goes through it.
///
/// One consequence worth knowing when a mux test behaves oddly on one machine:
/// a test process whose cwd is inside a checkout now reaches that checkout's
/// `.fno/config.toml`. Here `.fno/` is gitignored, so CI never has one, which
/// also means CI cannot see this class of leak in either direction.
fn project_root(cwd: &Path) -> PathBuf {
    match non_empty_env("FNO_REPO_ROOT") {
        Some(explicit) => PathBuf::from(explicit),
        None => repo_root_from(cwd),
    }
}

/// The project config roots, HIGHEST precedence first: this checkout, then the
/// canonical one behind it when this is a linked worktree.
pub(crate) fn config_roots(cwd: &Path) -> Vec<PathBuf> {
    config_roots_with(cwd, canonical_suppressed_by_env())
}

/// [`config_roots`] with the suppression decision passed in, so a test can
/// exercise the walk without depending on an env var it does not control.
fn config_roots_with(cwd: &Path, suppressed: bool) -> Vec<PathBuf> {
    let root = project_root(cwd);
    let canonical = canonical_root_with(&root, suppressed);
    std::iter::once(root).chain(canonical).collect()
}

/// Whether `$FNO_NO_CANONICAL_CONFIG` drops the canonical candidate.
///
/// Split from the env read so the rule is testable without mutating a variable
/// the whole process shares.
fn canonical_suppressed(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == std::ffi::OsStr::new("1"))
}

/// The live env read, in ONE place. Everything below takes the answer as an
/// argument, so a test never inherits it: `scripts/ci/preflight.sh` exports
/// `FNO_NO_CANONICAL_CONFIG=1` for its hermetic runner, which used to make the
/// canonical-candidate test assert `Some(...)` against a function forced to
/// return `None` - green everywhere except the one gate that runs before a
/// push.
pub(crate) fn canonical_suppressed_by_env() -> bool {
    canonical_suppressed(std::env::var_os("FNO_NO_CANONICAL_CONFIG").as_deref())
}

/// The main checkout behind a linked worktree, when the worktree has no config
/// of its own. `None` from the main checkout itself, or outside a repo.
///
/// I first argued this candidate was unnecessary because `setup-worktree.sh`
/// symlinks the config into every worktree. It does not always: `link_file`
/// skips a source that does not exist yet, and several creation paths treat
/// setup as best-effort, so a worktree made before the project config existed
/// stays bare forever. The Python loader carries the same candidate, so without
/// it `fno` and the mux disagree about the config in exactly that worktree.
///
/// Read from the `.git` FILE rather than by shelling out to git: a linked
/// worktree's gitdir points at `<canonical>/.git/worktrees/<name>`, so the
/// canonical root is the part before `/.git/`. Config climbs to canonical;
/// session state deliberately does not (`fno.paths`).
///
/// `fno_agent::paths::canonical_repo_root` answers the same question by
/// running `git worktree list --porcelain`. This is a second implementation
/// because crate `fno` does not depend on `fno-agent`, and the two differ in
/// method, not only in code: this one cannot see a repo whose git dir lives
/// outside the checkout, and it costs no subprocess on the attach path. Change
/// one and check the other.
///
/// `suppressed` is passed IN rather than read here, so a test never inherits
/// the env: `canonical_suppressed_by_env` is the one live read, in `config_roots`.
///
/// Preflight's hermetic runner drops THIS candidate only. Exactly "1"; any
/// other value is inert, matching `config/__init__.py` and
/// `fno_agent::agents_config` verbatim. A third reader with its own idea of
/// truthiness would resurrect the very split-brain this candidate fixes, just
/// for operators who set it to "0" or "true".
pub(crate) fn canonical_root_with(worktree: &Path, suppressed: bool) -> Option<PathBuf> {
    if suppressed {
        return None;
    }
    let gitdir = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let path = gitdir.trim().strip_prefix("gitdir:")?.trim();
    let root = path.split("/.git/worktrees/").next()?;
    let root = PathBuf::from(root);
    (root != worktree && root.is_dir()).then_some(root)
}

/// The `$FNO_REPO_ROOT`-free half of [`project_root`], so the walk is testable
/// without an env var the whole process shares.
///
/// Falls back to `cwd` outside a repo, which is where a bare `.fno/` would be.
pub(crate) fn repo_root_from(cwd: &Path) -> PathBuf {
    let mut dir = cwd;
    loop {
        // A linked worktree's `.git` is a FILE, not a directory.
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return cwd.to_path_buf(),
        }
    }
}

/// Resolve a `<section>.<key>` string with the same file precedence as
/// `agents_config::mux_bool` ($FNO_CONFIG sole > project-local > global).
/// Generalised from the mux-only reader so the open-plan helper reads
/// `[obsidian]` from the same ladder the `[mux]` keys use.
pub(crate) fn config_str(cwd: &Path, section: &str, key: &str) -> Option<String> {
    resolve_config_key(cwd, &|path| read_section_file(path, section, key))
}

pub(crate) fn config_nested_str(
    cwd: &Path,
    section: &str,
    subsection: &str,
    key: &str,
) -> Option<String> {
    resolve_config_key(cwd, &|path| {
        read_nested_file(path, section, subsection, key)
    })
}

/// One config value regardless of file format: the [`config_str`] walk with
/// a reader that parses TOML and YAML by suffix (the `fno config get`
/// chain), so a legacy `settings.yaml` pin answers class-home keys instead
/// of silently reading the platform default. Bare keys win over the legacy
/// `config:` envelope, the order `paths_cli::live_lookup` established.
pub(crate) fn config_str_any_format(cwd: &Path, section: &str, key: &str) -> Option<String> {
    resolve_config_key(cwd, &|path| {
        let doc = crate::config_cli::parse_config_file(path)?;
        read_json_section(&doc, section, key).or_else(|| {
            read_json_section(&crate::config_cli::unwrap_config_dict(&doc), section, key)
        })
    })
}

/// One `section.key` scalar out of a parsed config tree, the coercion
/// [`scalar`] applies: string, bool, integer or float as its raw text.
fn read_json_section(value: &serde_json::Value, section: &str, key: &str) -> Option<String> {
    let obj = value.as_object()?;
    let hit = obj.get(section)?.as_object()?.get(key)?;
    match hit {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn mux_restore_hold_workers(cwd: &Path) -> bool {
    config_nested_str(cwd, "mux", "restore", "hold_workers")
        .and_then(|value| parse_bool(&value))
        .unwrap_or(true)
}

/// What startup restore does with worker members. `hold` is the
/// shipped default: named held panes, resume on focus. `idle` leaves every
/// member an idle row. `resume` additionally runs the bulk restore driver at
/// startup, bringing each member back through its own harness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MuxRestorePolicy {
    #[default]
    Hold,
    Idle,
    Resume,
}

/// The legacy bool spelling mapped onto the policy it meant before the third
/// state existed.
pub(crate) fn policy_from_hold_workers(hold: bool) -> MuxRestorePolicy {
    if hold {
        MuxRestorePolicy::Hold
    } else {
        MuxRestorePolicy::Idle
    }
}

/// Resolve `[mux.restore] policy` (hold | idle | resume). A `policy` key
/// outranks the legacy `hold_workers` bool; an out-of-enum value falls back
/// to the SAFE state and says so on stderr, so a mistyped value can neither
/// silently respawn workers nor silently idle them.
pub(crate) fn mux_restore_policy(cwd: &Path) -> MuxRestorePolicy {
    if let Some(value) = config_nested_str(cwd, "mux", "restore", "policy") {
        return match value.as_str() {
            "hold" => MuxRestorePolicy::Hold,
            "idle" => MuxRestorePolicy::Idle,
            "resume" => MuxRestorePolicy::Resume,
            other => {
                eprintln!(
                    "fno mux: mux.restore.policy {other:?} is not hold|idle|resume; using hold; correct it with: {} (add --local for a project file)",
                    fno_proto::config_words::fix_command(
                        "mux.restore.policy",
                        other,
                        &["hold", "idle", "resume"],
                        false,
                    )
                );
                MuxRestorePolicy::Hold
            }
        };
    }
    policy_from_hold_workers(mux_restore_hold_workers(cwd))
}

/// A TOP-LEVEL key (no section) read from the EXPLICIT tier only: `$FNO_CONFIG`
/// (sole candidate) else the global config. The mux resolves its state root
/// through this, deliberately NOT through the project tier below: one
/// machine's mux fleet is shared infrastructure invoked from many cwds
/// (leads, watchdogs, mail inject, pane transport), and a cwd-anchored
/// project tier would silently split those external callers off a project's
/// sessions. Explicit isolation (`FNO_CONFIG`, inherited by every subprocess
/// an isolated environment spawns) is the supported isolation for the mux.
// The only callers sit behind cfg(not(test)), so the test leg sees no call.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn config_explicit_top_str(key: &str) -> Option<String> {
    if let Some(explicit) = non_empty_env_os("FNO_CONFIG") {
        return read_top_file(&PathBuf::from(explicit), key);
    }
    global_config_toml().and_then(|g| read_top_file(&g, key))
}

/// A TOP-LEVEL key read through the FULL ladder: `$FNO_CONFIG` (sole
/// candidate) else the project tier, else the global config. The lead page
/// resolver reads through this so the bridge serves the state root Python's
/// renderer wrote to (`fno.paths.state_dir()` is project-aware); the mux's
/// sockets and sidecars keep the existing explicit-only reader (see
/// [`config_explicit_top_str`]) because one machine's fleet is shared
/// infrastructure invoked from many cwds.
pub(crate) fn config_top_str(cwd: &Path, key: &str) -> Option<String> {
    resolve_config_key(cwd, &|path| read_top_file(path, key))
}

/// The per-user global config.toml: the config.toml SIBLING of
/// `$FNO_GLOBAL_SETTINGS_PATH` when set, else `$HOME/.fno/config.toml`. One
/// source for both the explicit tier and the section ladder's last rung, so
/// the two can never resolve different global files.
pub(crate) fn global_config_toml() -> Option<PathBuf> {
    match non_empty_env("FNO_GLOBAL_SETTINGS_PATH") {
        // Python's `_prefer_toml` substitutes the config.toml sibling ONLY
        // for a pin whose basename is exactly `settings.yaml` (and the unset
        // default below); every other non-empty pin is read AS the pinned
        // file. A direct `.toml` pin is therefore the toml candidate itself,
        // and a yaml-shaped pin under any other name is a file this TOML
        // reader cannot use - no sibling exists for Python to read either,
        // so the mirror invents none (the state-root yaml-divergence warning
        // covers a state_dir living there).
        Some(p) if Path::new(&p).file_name()? == "settings.yaml" => {
            Some(PathBuf::from(p).with_file_name("config.toml"))
        }
        Some(p) if Path::new(&p).extension().is_some_and(|e| e == "toml") => Some(PathBuf::from(p)),
        Some(_) => None,
        None => std::env::var_os("HOME").map(|h| Path::new(&h).join(".fno/config.toml")),
    }
}

/// The legacy settings.yaml at the same global location Python still reads as
/// a lower-priority candidate (its `_prefer_toml` keeps both files). Exposed
/// for the state-root resolver's divergence warning: a state_dir that lives
/// only in this file is invisible to every TOML-only reader here.
// Its caller is cfg(not(test)) too, so the test leg sees no call.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn global_settings_yaml_sibling() -> Option<PathBuf> {
    non_empty_env("FNO_GLOBAL_SETTINGS_PATH")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".fno/settings.yaml")))
        .filter(|p| p.is_file())
}

/// The file ladder shared by the section reader: `$FNO_CONFIG` (sole candidate,
/// read as-is) -> project roots -> global. `from_file` reads one candidate; a
/// `None` walks on to the next. The FNO_CONFIG read is `var_os` so a
/// non-UTF-8 pin reaches the reader exactly as it reaches every other
/// consumer of that variable.
pub(crate) fn resolve_config_key(
    cwd: &Path,
    from_file: &dyn Fn(&Path) -> Option<String>,
) -> Option<String> {
    if let Some(explicit) = non_empty_env_os("FNO_CONFIG") {
        return from_file(&PathBuf::from(explicit));
    }
    for root in config_roots(cwd) {
        if let Some(v) = from_file(&root.join(".fno/config.toml")) {
            return Some(v);
        }
    }
    global_config_toml().and_then(|g| from_file(&g))
}

/// The project `config.toml` candidates of `cwd`. A reader of a machine-only
/// key opens them to report rows it ignores, never to take one.
pub(crate) fn project_config_files(cwd: &Path) -> Vec<PathBuf> {
    config_roots(cwd)
        .into_iter()
        .map(|root| root.join(".fno/config.toml"))
        .collect()
}

/// `std::env::var_os` but an empty value reads as unset, the OsString twin of
/// [`non_empty_env`] for callers that build paths rather than parse text.
pub(crate) fn non_empty_env_os(key: &str) -> Option<std::ffi::OsString> {
    match std::env::var_os(key) {
        Some(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

/// `mux.<key>` from a config body, kept as a thin wrapper over the general
/// ladder so existing call sites and tests are unchanged.
fn mux_str(cwd: &Path, key: &str) -> Option<String> {
    config_str(cwd, "mux", key)
}

fn read_section_file(path: &Path, section: &str, key: &str) -> Option<String> {
    read_value(&std::fs::read_to_string(path).ok()?, section, key)
}

pub(crate) fn read_nested_file(
    path: &Path,
    section: &str,
    subsection: &str,
    key: &str,
) -> Option<String> {
    read_nested_value(
        &std::fs::read_to_string(path).ok()?,
        section,
        subsection,
        key,
    )
}

fn read_top_file(path: &Path, key: &str) -> Option<String> {
    read_top_value(&std::fs::read_to_string(path).ok()?, key)
}

/// A toml scalar as the raw string each caller re-coerces (bool ->
/// "true"/"false", int -> its digits). One coercion for both key shapes so a
/// padded or typed value cannot read differently at the top level than inside
/// a section.
fn scalar(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        _ => None,
    }
}

/// Read `<section>.<key>` from a flat config.toml body. Widened from the
/// mux-only `read_mux_value` so `[obsidian]` reads the same way.
fn read_value(content: &str, section: &str, key: &str) -> Option<String> {
    let t = content.parse::<toml::Table>().ok()?;
    scalar(t.get(section)?.as_table()?.get(key)?)
}

fn read_nested_value(content: &str, section: &str, subsection: &str, key: &str) -> Option<String> {
    let t = content.parse::<toml::Table>().ok()?;
    scalar(
        t.get(section)?
            .as_table()?
            .get(subsection)?
            .as_table()?
            .get(key)?,
    )
}

/// Read a top-level `<key>` (no section) from a flat config.toml body,
/// accepting the legacy `[config]`-wrapped shape Python's loader unwraps
/// (`SettingsModel::_unwrap`), so a pre-migration file cannot split the mux
/// from the root every Python surface uses. Other sections never answer: the
/// file is flat by design, so `[paths] state_dir` is not this key.
fn read_top_value(content: &str, key: &str) -> Option<String> {
    let t = content.parse::<toml::Table>().ok()?;
    // Wrapped beats direct on a dual-shape file, matching Python's
    // `_unwrap_config_dict` (`_deep_merge(rest, cfg)`: the `config:` block is
    // canonical, a stray top-level sibling is the legacy leftover).
    let wrapped = t
        .get("config")
        .and_then(|c| c.as_table())
        .and_then(|c| c.get(key))
        .and_then(scalar);
    let direct = t.get(key).and_then(scalar);
    wrapped.or(direct)
}

/// `mux.<key>` from a body; thin wrapper over [`read_value`], retained for the
/// existing tests that exercise the pure reader directly.
#[cfg(test)]
fn read_mux_value(content: &str, key: &str) -> Option<String> {
    read_value(content, "mux", key)
}

/// The mux's read of the `[obsidian]` block, for the open-plan helper. `enabled`
/// defaults false (absence = off); `vault` is the raw config value (a bare name,
/// an absolute path, or `~`-prefixed, all of which `link::plan_link` resolves).
/// Never synthesises a vault: `enabled` true with no vault yields `vault: None`
/// and the plan item stays unavailable rather than inventing a name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObsidianCfg {
    pub enabled: bool,
    pub vault: Option<String>,
}

impl ObsidianCfg {
    pub fn read(cwd: &Path) -> Self {
        ObsidianCfg {
            enabled: config_str(cwd, "obsidian", "enabled")
                .and_then(|v| parse_bool(&v))
                .unwrap_or(false),
            vault: config_str(cwd, "obsidian", "vault")
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty()),
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Resolve the `fno-agent` binary: `$FNO_AGENT_BIN`, else a sibling of the
/// running `fno` binary (the installed layout, mirroring the lane resolver's
/// ladder in `fno_proto::lane`), else bare `fno-agent` on PATH. Public: the
/// front door's `mail show` exec and the server's claim-sweep shell-out
/// resolve the same binary the same way.
/// The cargo profile dir (`…/target/debug`) of a running binary's directory,
/// when that binary is a dev-build artifact: `exe_dir` itself for a plain
/// binary, its parent for a TEST binary (cargo links those one level deeper,
/// at `…/target/debug/deps`). `None` outside a cargo target tree. Without
/// the `deps` arm, every test that resolves a paired binary through
/// [`paired_bin`] falls off the probe to PATH - green on a machine whose
/// PATH happens to carry an installed copy, red on CI, with no code
/// difference between the two.
fn dev_profile_dir(exe_dir: &Path) -> Option<PathBuf> {
    let is_profile = |d: &Path| {
        d.file_name()
            .is_some_and(|n| n == "debug" || n == "release")
    };
    if is_profile(exe_dir) {
        return Some(exe_dir.to_path_buf());
    }
    if exe_dir.file_name().is_some_and(|n| n == "deps") {
        let parent = exe_dir.parent()?;
        if is_profile(parent) {
            return Some(parent.to_path_buf());
        }
    }
    None
}

/// Resolve a paired binary that ships alongside this one: `$<env_var>` when
/// set, else a sibling of the running binary (the installed layout), else
/// the sibling crate's cargo target dir (dev builds keep per-crate target
/// dirs, so a freshly built `fno` would otherwise PATH-fall-back to a stale
/// binary), else bare `name` on PATH.
pub(crate) fn paired_bin(env_var: &str, name: &str) -> PathBuf {
    if let Some(v) = std::env::var_os(env_var) {
        return PathBuf::from(v);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    if let Some(dir) = &exe_dir {
        let sibling = dir.join(name);
        if sibling.exists() {
            return sibling;
        }
        if let Some(profile) = dev_profile_dir(dir) {
            if dir.file_name().is_some_and(|n| n == "deps") {
                // A test binary: resolve the sibling crate from THIS crate's
                // manifest dir. Under build.build-dir the exe sits under the
                // build base, so the old climb through crates/ leaves the
                // checkout; final binaries still land in the checkout's
                // crates/fno-agent/target/<profile>. Falls back to the bare
                // name on PATH, as before.
                let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../fno-agent/target")
                    .join(profile.file_name().unwrap())
                    .join(name);
                if dev.exists() {
                    return dev;
                }
            } else {
                // A plain final binary at …/crates/fno/target/<profile>: keep
                // the climb (final binaries stay in the checkout's target/).
                let dev = profile
                    .parent()
                    .and_then(|t| t.parent())
                    .and_then(|crate_dir| crate_dir.parent())
                    .map(|crates| {
                        crates
                            .join("fno-agent")
                            .join("target")
                            .join(profile.file_name().unwrap())
                            .join(name)
                    })
                    .filter(|p| p.exists());
                if let Some(dev) = dev {
                    return dev;
                }
            }
        }
    }
    PathBuf::from(name)
}

pub fn fno_agent_bin() -> PathBuf {
    paired_bin("FNO_AGENT_BIN", "fno-agent")
}

/// A runnable file: a regular file with an execute bit (unix), else any
/// regular file.
#[cfg(unix)]
fn is_runnable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.is_file() && {
        let mode = std::fs::metadata(p)
            .map(|m| m.permissions().mode())
            .unwrap_or(0);
        mode & 0o111 != 0
    }
}

#[cfg(not(unix))]
fn is_runnable(p: &Path) -> bool {
    p.is_file()
}

/// `$FNO_AGENT_BIN` when it names a runnable file, else None: an unset,
/// empty, or non-executable value falls through to the search rather than
/// failing, because a stale export must not make an installed binary
/// unreachable (the Python auto resolver answers the same way).
fn runnable_env_path(var: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(var)?;
    let raw = raw.to_string_lossy().trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let candidate = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(&raw)
    };
    if is_runnable(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// The first runnable `name` on `$PATH`, or None. The stdlib has no `which`.
fn path_lookup(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| is_runnable(p))
}

/// The Python auto-runtime resolution the status claim replaced. A stale,
/// empty, or non-executable `$FNO_AGENT_BIN` falls through to the search
/// instead of failing the exec, and the search keeps the legs
/// `cli/src/fno/rust_binary.py::resolve_binary` answered with that a bare
/// PATH fallback loses: the sibling beside the running front door, then the
/// dev-target climb, then PATH. The wheel-bundled `_bin` leg is reachable
/// through the sibling (the wheel script sits beside the front door and
/// resolves its own package). None means every leg missed; the caller
/// writes the refusal.
pub fn fno_agent_bin_auto() -> Option<PathBuf> {
    if let Some(found) = runnable_env_path("FNO_AGENT_BIN") {
        return Some(found);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    if let Some(dir) = &exe_dir {
        let sibling = dir.join("fno-agent");
        if is_runnable(&sibling) {
            return Some(sibling);
        }
        if let Some(profile) = dev_profile_dir(dir) {
            if dir.file_name().is_some_and(|n| n == "deps") {
                let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../fno-agent/target")
                    .join(profile.file_name().unwrap())
                    .join("fno-agent");
                if is_runnable(&dev) {
                    return Some(dev);
                }
            } else if let Some(dev) = profile
                .parent()
                .and_then(|t| t.parent())
                .and_then(|crate_dir| crate_dir.parent())
                .map(|crates| {
                    crates
                        .join("fno-agent")
                        .join("target")
                        .join(profile.file_name().unwrap())
                        .join("fno-agent")
                })
                .filter(|p| is_runnable(p))
            {
                return Some(dev);
            }
        }
    }
    path_lookup("fno-agent")
}

// ── overlay assembly ───────────────────────────────────────────────────────

/// Turn a `fno-agent digest --json` stdout blob into overlay lines. `None`
/// when the JSON is unparseable or the fold produced no `lines` (fail-quiet).
fn lines_from_json(stdout: &str) -> Option<Vec<TLine>> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let arr = v.get("lines")?.as_array()?;
    let lines: Vec<String> = arr
        .iter()
        .filter_map(|l| l.as_str())
        .map(str::to_string)
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(decorate(lines))
}

/// Frame the fold lines with a header + dismiss hint, padded to a common width
/// so the inverse-video block is a clean rectangle.
pub(crate) fn decorate(body: Vec<String>) -> Vec<TLine> {
    let mut out = Vec::with_capacity(body.len() + 2);
    out.push(TLine::line(TextStyle::Title, "while you were gone"));
    out.extend(body.into_iter().map(TLine::plain));
    out.push(TLine::line(TextStyle::Hint, "(any key to dismiss)"));
    let width = out
        .iter()
        .map(|l| l.text.chars().count())
        .max()
        .unwrap_or(0);
    out.into_iter().map(|l| l.pad_to(width)).collect()
}

/// The full attach-time decision. Returns overlay lines, or `None` to render
/// nothing. Fail-open at every step: a disabled knob, a too-recent detach, an
/// unknown cwd, a missing/slow/empty `fno-agent` all yield `None`.
pub async fn on_attach(session: &str, focused_cwd: &str) -> Option<Vec<TLine>> {
    let cwd = Path::new(focused_cwd);
    if !attach_digest_enabled(cwd) {
        return None;
    }
    // Threshold gate: only after an ABSENCE longer than the configured minutes.
    // No prior detach record (first attach) => nothing to catch up on.
    let last = read_detach_secs(session)?;
    if now_secs().saturating_sub(last) < threshold_secs(cwd) {
        return None;
    }
    let selector = selector_from_cwd(focused_cwd)?;

    // Scope the fold to the absence window: pass the detach time as epoch
    // seconds so the digest reports what changed WHILE AWAY, not lifetime
    // totals. Epoch avoids synthesizing an RFC3339 string in a crate with no
    // date library; `fno-agent` parses each row's ts to epoch for the compare.
    let since_epoch = last.to_string();
    let mut command = crate::process_admission::tokio_command(fno_agent_bin());
    command
        .args([
            "digest",
            "--session",
            &selector,
            "--since-epoch",
            &since_epoch,
            "--json",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // On timeout the future is dropped; kill_on_drop reaps the child so a
        // slow `fno-agent` can't leave an orphan behind on each attach.
        .kill_on_drop(true);
    let fut = crate::process_admission::tokio_output(&mut command);
    let output = tokio::time::timeout(SHELLOUT_TIMEOUT, fut)
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    lines_from_json(&String::from_utf8_lossy(output.stdout.as_slice()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_epoch_freezes_the_render_clock_and_a_bad_value_falls_through() {
        let _env = ENVIRONMENT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (var, prev) = ("FNO_DEMO_EPOCH", std::env::var_os("FNO_DEMO_EPOCH"));
        unsafe { std::env::set_var(var, "1794096000") };
        assert_eq!(now_secs(), 1_794_096_000);
        unsafe { std::env::set_var(var, "not-a-number") };
        assert_ne!(now_secs(), 1_794_096_000, "bad value reads the real clock");
        match prev {
            Some(v) => unsafe { std::env::set_var(var, v) },
            None => unsafe { std::env::remove_var(var) },
        }
    }

    #[test]
    fn config_reader_rows() {
        let cfg = "schema_version = 1\nstate_dir = \"~/.fno/\"\n";
        assert_eq!(read_top_value(cfg, "state_dir"), Some("~/.fno/".into()));
        assert_eq!(read_top_value(cfg, "schema_version"), Some("1".into()));
        // The legacy [config]-wrapped shape answers too (Python's loader
        // unwraps it) and WINS a dual-shape file, matching _unwrap_config_dict;
        // any OTHER section stays a different address.
        assert_eq!(
            read_top_value("[config]\nstate_dir = \"/x\"\n", "state_dir"),
            Some("/x".into())
        );
        assert_eq!(
            read_top_value(
                "state_dir = \"/new\"\n[config]\nstate_dir = \"/old\"\n",
                "state_dir"
            ),
            Some("/old".into())
        );
        assert_eq!(
            read_top_value("[paths]\nstate_dir = \"/x\"\n", "state_dir"),
            None
        );
        // Absent key, malformed body, non-scalar values: misses, never guesses.
        assert_eq!(read_top_value(cfg, "plans_dir"), None);
        assert_eq!(read_top_value("not toml {{{", "state_dir"), None);
        assert_eq!(
            read_top_value("state_dir = [\"a\", \"b\"]\n", "state_dir"),
            None
        );

        let body = "[mux.restore]\nhold_workers = false\n";
        assert_eq!(
            read_nested_value(body, "mux", "restore", "hold_workers"),
            Some("false".into())
        );

        let yaml = "[mux]\nattach_digest = false\nattach_digest_threshold_min = 30\n";
        assert_eq!(
            read_mux_value(yaml, "attach_digest").as_deref(),
            Some("false")
        );
        assert_eq!(
            parse_bool(&read_mux_value(yaml, "attach_digest").unwrap()),
            Some(false)
        );
        assert_eq!(
            read_mux_value(yaml, "attach_digest_threshold_min").as_deref(),
            Some("30")
        );
        assert_eq!(read_mux_value(yaml, "missing"), None);
    }

    #[test]
    fn the_top_ladder_reads_the_project_tier_the_explicit_reader_ignores() {
        let _env = super::ENVIRONMENT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("fno-top-ladder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let proj_state = base.join("proj-state");
        std::fs::create_dir_all(base.join(".git")).unwrap();
        std::fs::create_dir_all(base.join(".fno")).unwrap();
        std::fs::create_dir_all(&proj_state).unwrap();
        std::fs::write(
            base.join(".fno/config.toml"),
            format!("state_dir = \"{}\"\n", proj_state.display()),
        )
        .unwrap();
        let global = base.join("global-config.toml");
        std::fs::write(&global, "state_dir = \"/global/state\"\n").unwrap();
        let explicit = base.join("explicit-config.toml");
        std::fs::write(&explicit, "state_dir = \"/explicit/state\"\n").unwrap();
        // Save the ambient pins; a lib test process runs every module's
        // tests together, so the walk ends by restoring what it found.
        let ambient: Vec<(&str, Option<std::ffi::OsString>)> =
            ["FNO_CONFIG", "FNO_GLOBAL_SETTINGS_PATH", "FNO_REPO_ROOT"]
                .map(|k| (k, std::env::var_os(k)))
                .to_vec();
        for (key, _) in &ambient {
            std::env::remove_var(key);
        }
        std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", &global);

        // The project tier answers where the explicit-only reader saw only
        // the global file: this is the lead-page resolution the bridge owed
        // Python's renderer.
        assert_eq!(
            config_top_str(&base, "state_dir").as_deref(),
            Some(proj_state.to_str().unwrap())
        );
        // No project key: the global leg still answers.
        std::fs::write(base.join(".fno/config.toml"), "[mux]\n").unwrap();
        assert_eq!(
            config_top_str(&base, "state_dir").as_deref(),
            Some("/global/state")
        );
        // The explicit pin is the project-excluding sole candidate when set.
        std::env::set_var("FNO_CONFIG", &explicit);
        assert_eq!(
            config_top_str(&base, "state_dir").as_deref(),
            Some("/explicit/state")
        );
        for (key, value) in &ambient {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        std::fs::remove_dir_all(&base).ok();
    }
    #[test]
    fn json_lines_rows() {
        let json = r#"{"lines":["! 1 block (last: FAILURE) - resolved","PR #42 OPEN - CI SUCCESS - reviewed"]}"#;
        let lines = lines_from_json(json).expect("has lines");
        assert!(lines[0].starts_with("while you were gone"));
        assert!(lines.iter().any(|l| l.contains("#42")));
        assert!(lines.last().unwrap().starts_with("(any key to dismiss)"));
        // All padded to a common width (clean inverse rectangle).
        let w = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == w));

        assert!(lines_from_json(r#"{"lines":[]}"#).is_none());
        assert!(lines_from_json("not json").is_none());
        assert!(lines_from_json(r#"{"no_lines":1}"#).is_none());
    }

    #[test]
    fn config_layer_rows() {
        // The config ladder below reads FNO_CONFIG ambient, and the env-pinning
        // tests hold this same lock while theirs is set: without it, a sibling
        // fixture's pin short-circuits the ladder and status_row reads as its
        // default mid-race.
        let _env = super::ENVIRONMENT_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // mux is routinely attached from a subdirectory. Anchored on cwd, the
        // project layer reads <repo>/sub/.fno/config.toml, which does not
        // exist, and every project key silently reads as unset.
        let base = std::env::temp_dir().join(format!("fno-root-{}", std::process::id()));
        let deep = base.join("crates/fno/src");
        std::fs::create_dir_all(&deep).expect("scratch dirs");
        std::fs::create_dir_all(base.join(".git")).expect("repo marker");

        assert_eq!(repo_root_from(&deep), base, "walks up to the repo root");
        assert_eq!(repo_root_from(&base), base, "already at the root");

        // A linked worktree's `.git` is a file, not a directory.
        let wt = base.join("wt");
        std::fs::create_dir_all(wt.join("sub")).expect("worktree dirs");
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").expect("gitdir file");
        assert_eq!(repo_root_from(&wt.join("sub")), wt);

        // Outside a repo the walk cannot invent a root, so the caller's own
        // directory stays the place a bare `.fno/` would be.
        let orphan = std::env::temp_dir().join(format!("fno-orphan-{}", std::process::id()));
        std::fs::create_dir_all(&orphan).expect("orphan dir");
        assert!(
            orphan.starts_with(repo_root_from(&orphan)),
            "the result is always the caller's own directory or an ancestor of it"
        );

        std::fs::remove_dir_all(&base).ok();
        std::fs::remove_dir_all(&orphan).ok();

        // Absence is the normal case and stays quiet. Every OTHER read error is
        // a file the operator DOES have and the mux cannot use, and collapsing
        // those into "no config here" is the same silent drop as discarding a
        // value the resolver should have refused.
        let dir = std::env::temp_dir().join(format!("fno-readlayer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");

        let absent = dir.join("config.toml");
        assert_eq!(read_layer(&absent), (Vec::new(), Vec::new()), "quiet");

        // Invalid UTF-8 reproduces the class deterministically, with no
        // permission games that a root-run CI would skip straight past.
        let bad = dir.join("invalid-utf8.toml");
        std::fs::write(&bad, [0xff, 0xfe, 0x00]).expect("write");
        let (entries, warnings) = read_layer(&bad);
        assert!(entries.is_empty());
        assert_eq!(warnings.len(), 1, "must not read as absent: {warnings:?}");
        assert!(
            warnings[0].0.starts_with("keys on defaults: cannot read"),
            "meaning first, so a 40-column strip keeps it: {:?}",
            warnings[0].0
        );

        // A directory where a file belongs is the other everyday shape.
        let as_dir = dir.join("adir.toml");
        std::fs::create_dir_all(&as_dir).expect("dir");
        assert_eq!(read_layer(&as_dir).1.len(), 1);

        std::fs::remove_dir_all(&dir).ok();

        // I had assumed setup-worktree.sh always symlinks the config in. It does
        // not: link_file skips a source that does not exist yet, so a worktree
        // created before the project config existed stays bare, and without this
        // candidate the mux and the Python loader disagree about the config in
        // exactly that worktree.
        let base = std::env::temp_dir().join(format!("fno-canon-{}", std::process::id()));
        let canonical = base.join("footnote");
        // Deliberately not the real harness worktree location: the gitdir parse
        // is what is under test, and spelling that location out would add the
        // kind of hardcoded path literal the placement lint exists to prevent.
        let wt = canonical.join("wt/feature");
        std::fs::create_dir_all(wt.join("crates/fno")).expect("worktree dirs");
        std::fs::create_dir_all(canonical.join(".git/worktrees/feature")).expect("gitdir");
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}/.git/worktrees/feature\n", canonical.display()),
        )
        .expect("gitdir file");

        // Suppression is passed IN, never inherited: preflight's hermetic
        // runner exports FNO_NO_CANONICAL_CONFIG=1, which forced the plain
        // `canonical_root` to None and made this test fail in the one place it
        // most needed to run - the gate before a push. Taking it as an argument
        // also means these asserts cannot race a sibling test mutating a
        // process-wide variable.
        assert_eq!(
            canonical_root_with(&wt, false).as_deref(),
            Some(canonical.as_path()),
            "a linked worktree resolves the checkout behind it"
        );
        assert_eq!(
            config_roots_with(&wt.join("crates/fno"), false),
            vec![wt.clone(), canonical.clone()],
            "this checkout outranks canonical, and canonical is still reachable"
        );
        // The main checkout has no checkout behind it.
        assert_eq!(canonical_root_with(&canonical, false), None);
        // ...and the preflight seam really does drop the candidate.
        assert_eq!(
            canonical_root_with(&wt, true),
            None,
            "FNO_NO_CANONICAL_CONFIG=1 drops the canonical candidate"
        );
        assert_eq!(
            config_roots_with(&wt.join("crates/fno"), true),
            vec![wt.clone()],
            "and leaves this checkout as the only root"
        );

        // Only the exact value "1" suppresses the candidate, matching
        // config/__init__.py ("Exactly \"1\"; any other value inert") and
        // fno_agent::agents_config. A third reader with its own idea of
        // truthiness would recreate the split-brain for anyone who set it to
        // "0" or "true" meaning to turn it OFF.
        use std::ffi::OsStr;
        assert!(canonical_suppressed(Some(OsStr::new("1"))));
        for inert in ["0", "true", "2", "", "yes"] {
            assert!(
                !canonical_suppressed(Some(OsStr::new(inert))),
                "{inert:?} must be inert, not a suppression"
            );
        }
        assert!(!canonical_suppressed(None));

        std::fs::remove_dir_all(&base).ok();

        let root = std::env::temp_dir().join(format!("fno-status-row-{}", std::process::id()));
        let config_dir = root.join(".fno");
        std::fs::create_dir_all(root.join(".git")).expect("repo marker");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        std::fs::write(
            config_dir.join("config.toml"),
            "[mux]\nstatus_row = false\n",
        )
        .expect("config");
        assert!(!status_row_enabled(&root));

        std::fs::write(config_dir.join("config.toml"), "[mux]\n").expect("config without key");
        assert!(status_row_enabled(&root));
        std::fs::remove_dir_all(root).ok();
    }

    // The status claim's resolver keeps the Python auto semantics: a stale,
    // empty, or non-executable $FNO_AGENT_BIN falls through to the search
    // instead of failing the exec; a runnable override answers.
    #[test]
    fn fno_agent_bin_auto_falls_through_a_dead_override() {
        let dir = tempfile::tempdir().unwrap();
        let dead = dir.path().join("fno-agent");
        std::fs::write(&dead, b"payload").unwrap();
        // fs::write never sets an execute bit, so this override is dead.
        let prev = std::env::var_os("FNO_AGENT_BIN");
        std::env::set_var("FNO_AGENT_BIN", &dead);
        let resolved = fno_agent_bin_auto();
        match prev {
            Some(v) => std::env::set_var("FNO_AGENT_BIN", v),
            None => std::env::remove_var("FNO_AGENT_BIN"),
        }
        assert_ne!(
            resolved.as_deref(),
            Some(dead.as_path()),
            "a dead override must fall through, never answer"
        );
    }
    #[test]
    fn key_reader_rows() {
        let p = Path::new("/tmp/config.toml");

        // A value that is not a string parses as valid TOML and is not a key.
        // Filtering it out here left the resolver nothing to refuse, so the
        // entry vanished and the keyboard silently kept its default.
        let (entries, warnings) =
            keys_from_toml(p, "[mux.keys]\ndetach = 3\nzoom = false\nfind = \"F\"\n");
        assert_eq!(entries, vec![("find".to_string(), "F".to_string())]);
        assert_eq!(warnings.len(), 2, "both bad values reported: {warnings:?}");
        for want in ["detach", "zoom"] {
            assert!(
                warnings.iter().any(|w| w.0.contains(want)),
                "{want} must be named: {warnings:?}"
            );
        }

        // A file that will not parse defaults EVERY key, so it says so once
        // rather than once per missing binding.
        let (entries, warnings) = keys_from_toml(p, "[mux.keys\ndetach = \"Q\"\n");
        assert!(entries.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].0.contains("bad TOML") && warnings[0].0.contains("defaults"),
            "and says what the operator is getting: {:?}",
            warnings[0].0
        );

        // The ordinary cases stay quiet: a good file, and one with no [mux.keys]
        // at all, which is what almost every config looks like.
        assert_eq!(keys_from_toml(p, "[mux.keys]\ndetach = \"Q\"\n").1.len(), 0);
        assert_eq!(keys_from_toml(p, "[mux]\nhover_focus = false\n").1.len(), 0);

        // Python reads an explicitly pinned file as-is and parses YAML by
        // suffix, while every Rust reader here is TOML-only. That combination
        // used to mean `fno config` showed values the mux silently never saw.
        // TOML-only stays (fno_agent::agents_config settled the same way); what
        // changes is that it says so.
        for yaml in ["/tmp/settings.yaml", "/tmp/settings.yml", "/tmp/x.YAML"] {
            let w = warn_if_not_toml(Path::new(yaml))
                .unwrap_or_else(|| panic!("{yaml} must warn, not read as empty"));
            assert!(w.0.contains(yaml), "the warning names the file: {}", w.0);
            // Meaning BEFORE the path: the notice strip clips from the right, so
            // a path-first message is a truncated path and nothing else on a
            // 40-column terminal.
            let head: String = w.0.chars().take(38).collect();
            assert!(
                head.contains("defaults") && head.contains("not TOML"),
                "the first 38 columns must carry the meaning, got {head:?}"
            );
        }
        assert!(warn_if_not_toml(Path::new("/tmp/config.toml")).is_none());
        assert!(warn_if_not_toml(Path::new("/tmp/config.TOML")).is_none());
        // No extension is left alone rather than warned about on every run.
        assert!(warn_if_not_toml(Path::new("/tmp/fnoconfig")).is_none());

        let layer = |a: &str, k: &str| vec![(a.to_string(), k.to_string())];
        let merged = |a: Vec<(String, String)>, b: Vec<(String, String)>| {
            merge_key_layers(vec![a, b].into_iter())
        };
        // Global first, project on top. The resolver folds case, so these two
        // ids are ONE action and the higher layer has to win outright.
        assert_eq!(
            merged(layer("detach", "Q"), layer("Detach", "D")),
            layer("detach", "D")
        );
        // And the other way round, or the test would only prove that `D` sorts
        // before `Q`.
        assert_eq!(
            merged(layer("Detach", "D"), layer("detach", "Q")),
            layer("detach", "Q")
        );
        // Untouched actions from the lower layer still survive the merge.
        let global = vec![
            ("detach".to_string(), "Q".to_string()),
            ("zoom".to_string(), "z".to_string()),
        ];
        assert_eq!(
            merge_key_layers(vec![global, layer("DETACH", "D")].into_iter()),
            vec![
                ("detach".to_string(), "D".to_string()),
                ("zoom".to_string(), "z".to_string()),
            ]
        );
    }

    #[test]
    fn detach_file_rejects_traversal() {
        assert!(detach_file("../evil").is_none());
        assert!(detach_file("a/b").is_none());
        assert!(detach_file("").is_none());
        assert!(detach_file("main").is_some());
    }
}

#[cfg(test)]
mod user_theme_tests {
    use super::materialize_user_theme;
    use crate::theme::Theme;

    fn spec(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn built_ins_outrank_user_names_and_unknown_names_still_warn() {
        let shipped = Theme::from_name("gruvbox").0;
        let (user, _) = materialize_user_theme("gruvbox-custom", &spec(&[("base", "#000000")]));
        let table = vec![("gruvbox-custom".to_string(), user)];
        let (t, w) = Theme::from_name_in("gruvbox", &table);
        assert_eq!(t.name, "gruvbox");
        assert_eq!(t.base, shipped.base);
        assert!(w.is_none());
        let (t, w) = Theme::from_name_in("gruvbox-custom", &table);
        assert_eq!(t.name, "gruvbox-custom");
        assert!(w.is_none());
        let (_, w) = Theme::from_name_in("nowhere", &table);
        assert!(w.is_some_and(|x| x.0.contains("nowhere")));
    }
}
