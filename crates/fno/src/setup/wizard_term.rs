//! The wizard's terminal host: `fno do wizard`.
//!
//! A person at a terminal answers the pure flow in [crate::wizard] through
//! raw-mode keys when stdin is a tty, and through plain numbered lines
//! otherwise (a pane host piping stdin, for one). The host owns the real
//! subprocesses, the harness and model probes, and applies the committed
//! answers through the same lanes `fno config setup run` uses, so the two
//! surfaces can never disagree about what a setup writes.
//!
//! Sidecar files live beside the model catalog state, all best-effort:
//! `wizard-report.json` carries status, screens, checks and the redacted
//! apply JSON, `wizard-answers.toml` carries the committed answers keyed by
//! screen id, and `wizard-lock` carries the pid of the live run. A refusal
//! at the flag line or the lock writes nothing; a refusal at the stdin gate
//! writes `status: refused` and nothing else. A finished or skipped run
//! also writes `wizard-done`, the machine-level marker the bare-`fno`
//! first-run gate reads: a fresh install (or a cancelled wizard) leaves it
//! unset, so the person's first bare `fno` runs the wizard once before the
//! mux picker.

use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

use crossterm::cursor::MoveUp;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size, Clear, ClearType};
use serde_json::json;

use crate::model_catalog;
use crate::setup_autowire::HARNESS_LIST;
use crate::setup_detect;
use crate::setup_profile;
use crate::setup_run;
use crate::wizard::{
    self, Answer, Conf, Found, Hidden, Next, Pick, Preset, Probe, Probes, Prompter, State, Ticks,
};

const USAGE: &str = "Usage: fno do wizard [--preset aggressive|balanced|user-reviewed] [--join <profile>] [--json]
Interactive onboarding: asks, probes one harness until one works, then applies through the same lanes as fno config setup run. Needs a terminal on stdin; an unattended machine uses fno config setup run --dry-run --json.";

/// Below this many options a filter input is noise; a list that long earns
/// the `/`-free always-on search line.
const SEARCH_MIN: usize = 12;

fn sidecar() -> PathBuf {
    crate::state_layout::place(&model_catalog::state_dir(), "sidecar")
}

fn report_path() -> PathBuf {
    sidecar().join("wizard-report.json")
}

fn answers_path() -> PathBuf {
    sidecar().join("wizard-answers.toml")
}

fn lock_path() -> PathBuf {
    sidecar().join("wizard-lock")
}

/// The first-run marker, inside the `sidecar/` folder the state-root
/// inventory already owns: a finished or skipped wizard writes it, so the
/// bare-`fno` gate fires once per machine, never on every launch.
fn done_marker_in(state_dir: &std::path::Path) -> PathBuf {
    crate::state_layout::place(state_dir, "sidecar").join("wizard-done")
}

fn done_marker_path() -> PathBuf {
    done_marker_in(&model_catalog::state_dir())
}

/// True while the machine's wizard has never finished and the machine has
/// never been set up: the bare-`fno` first-run gate runs the wizard once,
/// then opens the mux. A machine that already carries config predates the
/// wizard marker, so the gate stamps it and stands down. `pub`, not
/// `pub(crate)`: the front door's bin target reads it across the crate
/// boundary.
pub fn first_run_needed() -> bool {
    let state_dir = model_catalog::state_dir();
    if !first_run_needed_in(&state_dir) {
        return false;
    }
    if machine_configured_in(&state_dir) {
        write_done_marker();
        return false;
    }
    true
}

fn first_run_needed_in(state_dir: &std::path::Path) -> bool {
    !done_marker_in(state_dir).exists()
}

/// A machine counts as set up when its global config sets any key, or an
/// older setup run left its done marker or a joined profile behind.
fn machine_configured_in(state_dir: &std::path::Path) -> bool {
    let sidecar = crate::state_layout::place(state_dir, "sidecar");
    if sidecar.join("setup-done").exists() || sidecar.join("setup-profile.toml").exists() {
        return true;
    }
    fs::read_to_string(state_dir.join("config.toml"))
        .map(|text| {
            text.lines().any(|line| {
                let line = line.trim();
                !line.is_empty() && !line.starts_with('#')
            })
        })
        .unwrap_or(false)
}

/// The live value of a dotted key in the global config, as the text the
/// wizard's rows carry. `None` when the file, the key, or a scalar value
/// is missing.
fn global_config_value(key: &str) -> Option<String> {
    let text = fs::read_to_string(crate::config_defaults::global_config_path()).ok()?;
    let root = text.parse::<toml::Value>().ok()?;
    let mut cur = &root;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    match cur {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Boolean(_) | toml::Value::Integer(_) | toml::Value::Float(_) => {
            Some(cur.to_string())
        }
        _ => None,
    }
}

/// Best-effort like every sidecar write: a marker that cannot land only
/// means the gate offers the wizard again next launch, so an error prints
/// and the wizard's success never depends on this write.
pub(crate) fn write_done_marker() {
    let path = done_marker_path();
    if let Some(dir) = path.parent() {
        if let Err(e) = fs::create_dir_all(dir) {
            eprintln!("fno do wizard: cannot create {}: {e}", dir.display());
            return;
        }
    }
    if let Err(e) = fs::write(&path, setup_run::marker_line()) {
        eprintln!("fno do wizard: cannot write {}: {e}", path.display());
    }
}

fn parse_preset(word: &str) -> Option<Preset> {
    match word {
        "aggressive" => Some(Preset::Aggressive),
        "balanced" => Some(Preset::Balanced),
        "user-reviewed" => Some(Preset::UserReviewed),
        _ => None,
    }
}

/// One output line that works in both terminal modes: raw mode needs the
/// explicit carriage return or every line staircases one column right.
fn term_line(raw: bool, text: &str) {
    if raw {
        let mut out = io::stdout();
        let _ = queue!(out, Print(format!("{text}\r\n")));
        let _ = out.flush();
    } else {
        println!("{text}");
    }
}

/// The keys the flow cares about. Everything else (resize, paste, function
/// keys) is filtered out at the read boundary.
enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Backspace,
    Char(char),
    CtrlC,
    /// Ctrl-X: skip the whole wizard with safe defaults. Not Ctrl-S: a terminal reads that as flow control and freezes.
    Skip,
    Space,
}

/// The first terminal read failure this run hit. Every prompt maps a `None`
/// read to its cancel arm, so the host checks this before it calls the end a
/// cancel: a person who pressed nothing must never read "You cancelled".
static READ_ERROR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn note_read_error(e: &io::Error) {
    READ_ERROR.get_or_init(|| e.to_string());
}

/// Drop keys typed before the first screen: under `curl | sh` the person
/// waited through the install and harness wiring, and a stray Esc or Enter
/// in the tty buffer would answer the first question for them.
fn flush_typeahead() {
    // SAFETY: tcflush on fd 0 only discards pending input; no memory is touched.
    unsafe {
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
}

fn read_key_press() -> Option<Key> {
    loop {
        let ev = match event::read() {
            Ok(ev) => ev,
            Err(e) => {
                note_read_error(&e);
                return None;
            }
        };
        let Event::Key(key) = ev else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let k = match key.code {
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::Left => Key::Left,
            KeyCode::Right => Key::Right,
            KeyCode::Enter => Key::Enter,
            KeyCode::Esc => Key::Esc,
            KeyCode::Backspace => Key::Backspace,
            KeyCode::Char(' ') => Key::Space,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Key::CtrlC,
            KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => Key::Skip,
            KeyCode::Char(c) => Key::Char(c),
            // Home, End, function and media keys: not part of the flow, so
            // the read loop waits for the next press instead of mapping them.
            _ => continue,
        };
        return Some(k);
    }
}

/// One draw of a list screen. `drawn` tracks the previous draw's physical
/// row count so a key press repaints in place: move up over the old block,
/// clear down, print the new one. Raw mode needs `\r\n`, not `\n`.
///
/// The count is physical terminal rows, not logical lines. A long line
/// wraps, and the cursor rests one row below the block after every draw,
/// so the move-up must cover every row the block occupies; the old
/// `saturating_sub(1)` left the prompt line alive above every repaint
/// (the question reprinted once per key press). Escape
/// sequences around a line print nothing and add no rows.
fn draw_list(
    rows: &[(bool, bool, &str)],
    prompt: &str,
    hint: &str,
    search: Option<&str>,
    drawn: &mut usize,
) {
    let width = size().map(|(w, _)| w as usize).unwrap_or(80);
    let mut total = physical_rows(prompt, width);
    for (_, tick, text) in rows {
        let ticked = if *tick { "[x] " } else { "[ ] " };
        total += physical_rows(&format!("  {ticked}{text}"), width);
    }
    if let Some(q) = search {
        total += physical_rows(&format!("search: {q}"), width);
    }
    total += physical_rows(hint, width);
    let mut out = io::stdout();
    if *drawn > 0 {
        let _ = queue!(out, MoveUp(*drawn as u16), Clear(ClearType::FromCursorDown));
    }
    let _ = queue!(out, Print(format!("{prompt}\r\n")));
    for (cursor, tick, text) in rows {
        let ticked = if *tick { "[x] " } else { "[ ] " };
        // The cursor row is reverse video: the `terminal` cursor of the mux.
        if *cursor {
            let _ = queue!(out, SetAttribute(Attribute::Reverse));
        }
        let _ = queue!(out, Print(format!("  {ticked}{text}")));
        if *cursor {
            let _ = queue!(out, SetAttribute(Attribute::Reset));
        }
        let _ = queue!(out, Print("\r\n"));
    }
    if let Some(q) = search {
        let _ = queue!(out, Print(format!("search: {q}\r\n")));
    }
    let _ = queue!(out, SetAttribute(Attribute::Dim));
    let _ = queue!(out, Print(format!("{hint}\r\n")));
    let _ = queue!(out, SetAttribute(Attribute::Reset));
    let _ = out.flush();
    *drawn = total;
}

/// Physical terminal rows one logical line occupies at `width`: its
/// character count rounded up, never zero (an empty line still takes a
/// row). Escape sequences are never passed here. Wide (double-column)
/// characters are counted as one column, which undercounts rows for
/// lines with wide characters; the wizard prints no wide text.
fn physical_rows(text: &str, width: usize) -> usize {
    let width = width.max(1);
    text.chars().count().div_ceil(width).max(1)
}

/// The real prompter. Raw mode gets single-key answers with an in-place
/// redrawn cursor; line mode gets the numbered-list transcript any pane can
/// read. Back is offered only while `back_live`, which the host refreshes
/// from the flow's write latch before every screen.
struct TermPrompter {
    raw: bool,
    back_live: bool,
    json: bool,
    /// Set when the person chose to skip the whole wizard.
    skip: bool,
}

impl Prompter for TermPrompter {
    fn confirm(&mut self, _screen: &'static str, prompt: &str, default: bool) -> Conf {
        if self.raw {
            self.confirm_raw(prompt, default)
        } else {
            self.confirm_line(prompt, default)
        }
    }

    fn confirm_explicit(&mut self, _screen: &'static str, prompt: &str) -> Conf {
        if self.raw {
            self.confirm_explicit_raw(prompt)
        } else {
            self.confirm_explicit_line(prompt)
        }
    }

    fn select(
        &mut self,
        _screen: &'static str,
        prompt: &str,
        options: &[&str],
        default: usize,
    ) -> Pick {
        if self.raw {
            self.select_raw(prompt, options, default)
        } else {
            self.select_line(prompt, options, default)
        }
    }

    fn checklist(
        &mut self,
        _screen: &'static str,
        prompt: &str,
        options: &[&str],
        defaults: &[usize],
    ) -> Ticks {
        if self.raw {
            self.checklist_raw(prompt, options, defaults)
        } else {
            self.checklist_line(prompt, options, defaults)
        }
    }

    fn secret(&mut self, _screen: &'static str, prompt: &str) -> Hidden {
        if self.raw {
            self.secret_raw(prompt)
        } else {
            self.secret_line(prompt)
        }
    }

    fn note(&mut self, _screen: &'static str, text: &str) {
        if self.json {
            return;
        }
        term_line(self.raw, text);
    }

    fn progress(&mut self, screen: &'static str, label: &str) {
        self.note(screen, label);
    }
}

impl TermPrompter {
    /// Line-mode echo: stdout normally, stderr in json mode so stdout
    /// carries one JSON value per the json-output contract.
    fn say(&self, text: &str) {
        if self.json {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    }

    fn confirm_raw(&mut self, prompt: &str, default: bool) -> Conf {
        let d = if default { "Y/n" } else { "y/N" };
        let mut hint = String::from("enter = default, esc = cancel, ctrl-x = skip setup");
        if self.back_live {
            hint.push_str(", b or left = back");
        }
        term_line(true, &format!("{prompt} ({d})"));
        term_line(true, &format!("  [{hint}]"));
        loop {
            match read_key_press() {
                Some(Key::Skip) => {
                    self.skip = true;
                    return Conf::Cancel;
                }
                None | Some(Key::Esc) | Some(Key::CtrlC) => return Conf::Cancel,
                Some(Key::Char('y' | 'Y')) => return Conf::Yes,
                Some(Key::Char('n' | 'N')) => return Conf::No,
                Some(Key::Enter) => return if default { Conf::Yes } else { Conf::No },
                Some(Key::Left) | Some(Key::Char('b')) if self.back_live => return Conf::Back,
                _ => {}
            }
        }
    }

    fn confirm_line(&mut self, prompt: &str, default: bool) -> Conf {
        let d = if default { "Y/n" } else { "y/N" };
        loop {
            self.say(&format!("{prompt} ({d})"));
            let answer = match read_line() {
                Some(a) => a,
                None => return Conf::Cancel,
            };
            match answer.as_str() {
                "" => return if default { Conf::Yes } else { Conf::No },
                "y" | "Y" | "yes" => return Conf::Yes,
                "n" | "N" | "no" => return Conf::No,
                "b" | "back" if self.back_live => return Conf::Back,
                "skip" => {
                    self.skip = true;
                    return Conf::Cancel;
                }
                "cancel" | "q" | "quit" => return Conf::Cancel,
                _ => {
                    let words = if self.back_live {
                        "y, n, back, skip or cancel"
                    } else {
                        "y, n or cancel"
                    };
                    self.say(&format!("  answer {words}."));
                }
            }
        }
    }

    /// The explicit door: no Enter default exists, so raw Enter says so on
    /// one line and the prompt waits again. The prompt lines
    /// print once before the loop, so Enter never repaints them.
    fn confirm_explicit_raw(&mut self, prompt: &str) -> Conf {
        let mut hint = String::from("y = yes, n = no, esc = cancel, ctrl-x = skip setup");
        if self.back_live {
            hint.push_str(", b or left = back");
        }
        term_line(true, &format!("{prompt} (y/n)"));
        term_line(true, &format!("  [{hint}]"));
        loop {
            match read_key_press() {
                Some(Key::Skip) => {
                    self.skip = true;
                    return Conf::Cancel;
                }
                None | Some(Key::Esc) | Some(Key::CtrlC) => return Conf::Cancel,
                Some(Key::Char('y' | 'Y')) => return Conf::Yes,
                Some(Key::Char('n' | 'N')) => return Conf::No,
                Some(Key::Enter) => {
                    term_line(true, "  enter does not answer; press y or n.");
                }
                Some(Key::Left) | Some(Key::Char('b')) if self.back_live => return Conf::Back,
                _ => {}
            }
        }
    }

    fn confirm_explicit_line(&mut self, prompt: &str) -> Conf {
        loop {
            self.say(&format!("{prompt} (y/n)"));
            let answer = match read_line() {
                Some(a) => a,
                None => return Conf::Cancel,
            };
            match answer.as_str() {
                "y" | "Y" | "yes" => return Conf::Yes,
                "n" | "N" | "no" => return Conf::No,
                "b" | "back" if self.back_live => return Conf::Back,
                "skip" => {
                    self.skip = true;
                    return Conf::Cancel;
                }
                "cancel" | "q" | "quit" => return Conf::Cancel,
                // Line mode has no default either: an empty line asks again.
                _ => self.say("  answer y or n."),
            }
        }
    }

    fn select_raw(&mut self, prompt: &str, options: &[&str], default: usize) -> Pick {
        let searching = options.len() >= SEARCH_MIN;
        let mut query = String::new();
        let mut drawn = 0usize;
        let mut sel = default.min(options.len().saturating_sub(1));
        let mut hint =
            String::from("up/down = move, enter = choose, esc = cancel, ctrl-x = skip setup");
        if self.back_live {
            hint.push_str(", b or left = back");
        }
        if searching {
            hint.push_str(", type = filter");
        }
        loop {
            let view = filtered_view(options, searching, &query);
            if sel >= view.len() {
                sel = view.len().saturating_sub(1);
            }
            let rows: Vec<(bool, bool, &str)> = view
                .iter()
                .enumerate()
                .map(|(i, oi)| (i == sel, false, options[*oi]))
                .collect();
            draw_list(
                &rows,
                prompt,
                &hint,
                if searching {
                    Some(query.as_str())
                } else {
                    None
                },
                &mut drawn,
            );
            match read_key_press() {
                Some(Key::Skip) => {
                    self.skip = true;
                    return Pick::Cancel;
                }
                None | Some(Key::Esc) | Some(Key::CtrlC) => return Pick::Cancel,
                Some(Key::Up) => sel = sel.saturating_sub(1),
                Some(Key::Down) => {
                    if sel + 1 < view.len() {
                        sel += 1;
                    }
                }
                Some(Key::Enter) => {
                    return match view.get(sel) {
                        Some(oi) => Pick::Ok(*oi),
                        None => Pick::Cancel,
                    };
                }
                Some(Key::Char(c)) if searching && c.is_ascii_alphanumeric() => {
                    query.push(c.to_ascii_lowercase());
                }
                Some(Key::Backspace) if searching => {
                    query.pop();
                }
                Some(Key::Left) | Some(Key::Char('b')) if self.back_live => return Pick::Back,
                Some(Key::Char(c)) if !searching && c.is_ascii_digit() => {
                    let n = c.to_digit(10).unwrap_or(0) as usize;
                    if n >= 1 {
                        if let Some(pos) = view.iter().position(|oi| *oi == n - 1) {
                            sel = pos;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn select_line(&mut self, prompt: &str, options: &[&str], default: usize) -> Pick {
        self.say(prompt);
        for (i, o) in options.iter().enumerate() {
            self.say(&format!("  {}) {o}", i + 1));
        }
        loop {
            print!(
                "  number 1-{}, or b = back, cancel = quit [{}] ",
                options.len(),
                default + 1
            );
            let _ = io::stdout().flush();
            let answer = match read_line() {
                Some(a) => a,
                None => return Pick::Cancel,
            };
            if answer.is_empty() {
                return Pick::Ok(default);
            }
            if let Ok(n) = answer.parse::<usize>() {
                if n >= 1 && n <= options.len() {
                    return Pick::Ok(n - 1);
                }
            }
            if (answer == "b" || answer == "back") && self.back_live {
                return Pick::Back;
            }
            if answer == "skip" {
                self.skip = true;
                return Pick::Cancel;
            }
            if answer == "cancel" || answer == "q" || answer == "quit" {
                return Pick::Cancel;
            }
            let words = if self.back_live {
                "a number, b or cancel"
            } else {
                "a number or cancel"
            };
            self.say(&format!("  answer {words}."));
        }
    }

    fn checklist_raw(&mut self, prompt: &str, options: &[&str], defaults: &[usize]) -> Ticks {
        let mut ticks: Vec<bool> = (0..options.len()).map(|i| defaults.contains(&i)).collect();
        let searching = options.len() >= SEARCH_MIN;
        let mut query = String::new();
        let mut drawn = 0usize;
        let mut sel = 0usize;
        let mut hint = String::from(
            "up/down = move, space = toggle, enter = confirm, esc = cancel, ctrl-x = skip setup",
        );
        if self.back_live {
            hint.push_str(", b or left = back");
        }
        if searching {
            hint.push_str(", type = filter");
        }
        loop {
            let view = filtered_view(options, searching, &query);
            if sel >= view.len() {
                sel = view.len().saturating_sub(1);
            }
            let rows: Vec<(bool, bool, &str)> = view
                .iter()
                .enumerate()
                .map(|(i, oi)| (i == sel, ticks[*oi], options[*oi]))
                .collect();
            draw_list(
                &rows,
                prompt,
                &hint,
                if searching {
                    Some(query.as_str())
                } else {
                    None
                },
                &mut drawn,
            );
            match read_key_press() {
                Some(Key::Skip) => {
                    self.skip = true;
                    return Ticks::Cancel;
                }
                None | Some(Key::Esc) | Some(Key::CtrlC) => return Ticks::Cancel,
                Some(Key::Up) => sel = sel.saturating_sub(1),
                Some(Key::Down) => {
                    if sel + 1 < view.len() {
                        sel += 1;
                    }
                }
                Some(Key::Space) => {
                    if let Some(oi) = view.get(sel) {
                        ticks[*oi] = !ticks[*oi];
                    }
                }
                Some(Key::Enter) => {
                    let picked: Vec<usize> = (0..options.len()).filter(|i| ticks[*i]).collect();
                    return Ticks::Ok(picked);
                }
                Some(Key::Char(c)) if searching && c.is_ascii_alphanumeric() => {
                    query.push(c.to_ascii_lowercase());
                }
                Some(Key::Backspace) if searching => {
                    query.pop();
                }
                Some(Key::Left) | Some(Key::Char('b')) if self.back_live => return Ticks::Back,
                _ => {}
            }
        }
    }

    fn checklist_line(&mut self, prompt: &str, options: &[&str], defaults: &[usize]) -> Ticks {
        let mut ticks: Vec<bool> = (0..options.len()).map(|i| defaults.contains(&i)).collect();
        self.say(prompt);
        loop {
            for (i, o) in options.iter().enumerate() {
                let t = if ticks[i] { "x" } else { " " };
                self.say(&format!("  {}) [{t}] {o}", i + 1));
            }
            print!("  numbers to toggle, space-separated; enter = done; b = back; cancel = quit: ");
            let _ = io::stdout().flush();
            let answer = match read_line() {
                Some(a) => a,
                None => return Ticks::Cancel,
            };
            if answer.is_empty() {
                return Ticks::Ok((0..options.len()).filter(|i| ticks[*i]).collect());
            }
            if answer == "skip" {
                self.skip = true;
                return Ticks::Cancel;
            }
            if answer == "cancel" || answer == "q" || answer == "quit" {
                return Ticks::Cancel;
            }
            if (answer == "b" || answer == "back") && self.back_live {
                return Ticks::Back;
            }
            let mut ok = true;
            for tok in answer
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
            {
                match tok.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= options.len() => {
                        ticks[n - 1] = !ticks[n - 1];
                    }
                    _ => {
                        self.say(&format!("  no option {tok}."));
                        ok = false;
                    }
                }
            }
            if !ok {
                let words = if self.back_live {
                    "numbers, b or cancel"
                } else {
                    "numbers or cancel"
                };
                self.say(&format!("  answer {words}."));
            }
        }
    }

    fn secret_raw(&mut self, prompt: &str) -> Hidden {
        let mut out = io::stdout();
        let _ = queue!(out, Print(format!("{prompt}\r\n")));
        let _ = out.flush();
        let mut value = String::new();
        loop {
            match read_key_press() {
                Some(Key::Skip) => {
                    self.skip = true;
                    let _ = queue!(out, Print("\r\n"));
                    let _ = out.flush();
                    return Hidden::Cancel;
                }
                None | Some(Key::Esc) | Some(Key::CtrlC) => {
                    let _ = queue!(out, Print("\r\n"));
                    let _ = out.flush();
                    return Hidden::Cancel;
                }
                Some(Key::Enter) => {
                    let _ = queue!(out, Print("\r\n"));
                    let _ = out.flush();
                    return if value.is_empty() {
                        Hidden::Skipped
                    } else {
                        Hidden::Value(value)
                    };
                }
                Some(Key::Backspace) => {
                    value.pop();
                }
                Some(Key::Char(c)) => {
                    value.push(c);
                    let _ = queue!(out, Print("*"));
                    let _ = out.flush();
                }
                _ => {}
            }
        }
    }

    fn secret_line(&mut self, prompt: &str) -> Hidden {
        self.say(prompt);
        match read_line() {
            None => Hidden::Cancel,
            Some(w) if w == "cancel" || w == "q" || w == "quit" => Hidden::Cancel,
            Some(w) if (w == "b" || w == "back") && self.back_live => Hidden::Back,
            Some(w) if w.is_empty() => Hidden::Skipped,
            Some(w) => Hidden::Value(w),
        }
    }
}

/// The visible option indices under the current filter. An empty or short
/// query shows everything, so the no-search path and the cleared-filter path
/// are the same list.
fn filtered_view(options: &[&str], searching: bool, query: &str) -> Vec<usize> {
    if searching && !query.is_empty() {
        let q = query.to_lowercase();
        options
            .iter()
            .enumerate()
            .filter(|(_, o)| o.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    } else {
        (0..options.len()).collect()
    }
}

fn read_line() -> Option<String> {
    let mut buf = String::new();
    match io::stdin().read_line(&mut buf) {
        Ok(0) => None,
        Ok(_) => Some(buf.trim().to_string()),
        Err(e) => {
            note_read_error(&e);
            None
        }
    }
}

/// Restores the terminal even on a panic: raw mode left on would leave the
/// person's shell echoing nothing.
struct RawGuard {
    active: bool,
}

impl RawGuard {
    fn enable_if(active: bool) -> RawGuard {
        let enabled = active && enable_raw_mode().is_ok();
        RawGuard { active: enabled }
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = disable_raw_mode();
        }
    }
}

/// One wizard at a time per user: the pid file is both the lock and the
/// recovery hint. Removed on every exit path, panics included; only a hard
/// kill leaks it, and then the refusal names the remove command.
struct LockGuard {
    path: PathBuf,
}

impl LockGuard {
    fn take(path: PathBuf) -> Result<LockGuard, ()> {
        if let Ok(text) = fs::read_to_string(&path) {
            eprintln!(
                "Another setup run may be live (process {}). Setup stops here.",
                text.trim()
            );
            eprintln!(
                "If that run is gone, delete {} and start again.",
                path.display()
            );
            return Err(());
        }
        if let Err(e) = fs::write(&path, format!("{}\n", std::process::id())) {
            eprintln!(
                "fno do wizard: cannot write the lock {}: {e}",
                path.display()
            );
            return Err(());
        }
        Ok(LockGuard { path })
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The one detection pass behind the flow's first screens: markers from the
/// sidecar, the live band clause parsed by the same parser the run step
/// uses, harness presence from `setup_detect`, and env names plus models
/// from the bundled catalog. Read-only; a missing catalog just means empty
/// screens, which the flow self-skips legally.
fn real_detect() -> wizard::Detect {
    let mut detect = wizard::Detect::fresh();
    detect.markers_present =
        setup_profile::profile_path().exists() || setup_profile::in_progress_flag().exists();
    detect.auto_merge = global_config_value("auto_merge.enabled").and_then(|v| v.parse().ok());
    detect.band = setup_detect::budget_clause().and_then(|c| setup_detect::parse_budget_clause(&c));
    detect.harnesses = detect_harnesses();
    let (keys, models) = catalog_keys_and_models();
    detect.env_keys = keys;
    detect.models = models;
    detect
}

fn detect_harnesses() -> Vec<Found> {
    let doc = setup_detect::detect(&setup_run::repo_root(), None);
    let rows = doc
        .get("harnesses")
        .and_then(|h| h.as_array())
        .cloned()
        .unwrap_or_default();
    found_harnesses(&rows)
}

/// The wizard's harness vec models found machines (`Found`'s contract), so
/// the look screen's count, the checklist's default ticks and the harness
/// gate's installed grace all read it as "found". Detection looks at every
/// known harness; a row whose binary is not on PATH is left out here.
fn found_harnesses(rows: &[serde_json::Value]) -> Vec<Found> {
    let mut found = Vec::new();
    for row in rows {
        let on_path = row
            .get("on_path")
            .and_then(|p| p.as_bool())
            .unwrap_or(false);
        if !on_path {
            continue;
        }
        let name = row.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if let Some(h) = HARNESS_LIST.iter().find(|h| h.name == name) {
            found.push(Found {
                name: h.name,
                by: "on PATH",
            });
        }
    }
    found
}

fn catalog_keys_and_models() -> (Vec<(&'static str, &'static str)>, Vec<String>) {
    let mut keys = Vec::new();
    let mut models: Vec<String> = Vec::new();
    let dir = model_catalog::state_dir();
    let _ = model_catalog::refresh_if_stale(&dir);
    let Ok(catalog) = model_catalog::load(&dir) else {
        return (keys, models);
    };
    for (harness, provider) in [
        ("claude", "anthropic"),
        ("codex", "openai"),
        ("gemini", "google"),
    ] {
        let Some(p) = catalog.get(provider) else {
            continue;
        };
        if let Some(env0) = p.env.first() {
            if std::env::var_os(env0).is_some() {
                // State owns &'static strs; the env name outlives the run,
                // so leak the one short string rather than rework the flow.
                let leaked: &'static str = Box::leak(env0.clone().into_boxed_str());
                keys.push((harness, leaked));
            }
        }
        let mut ids = p.model_ids();
        ids.truncate(8);
        models.extend(ids);
    }
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| seen.insert(m.clone()));
    (keys, models)
}

/// Real subprocess probes: one tiny prompt per harness or model through the
/// same bounded runner detection uses, so a hung CLI can never hang the
/// wizard past the killer's timeout.
struct RealProbes {
    exe: PathBuf,
    raw: bool,
    quiet: bool,
}

impl RealProbes {
    fn spawn_probe(&mut self, harness: &str, model: Option<&str>) -> Probe {
        let exe = self.exe.to_string_lossy().into_owned();
        let mut argv: Vec<&str> = vec![
            exe.as_str(),
            "agent",
            "spawn",
            "-H",
            harness,
            "-p",
            "-t",
            "60",
        ];
        if let Some(m) = model {
            argv.push("-m");
            argv.push(m);
        }
        argv.push("Reply with the one word ok.");
        if !self.quiet {
            let with = model.map(|m| format!(" {m}")).unwrap_or_default();
            term_line(self.raw, &format!("Testing {harness}{with} ..."));
        }
        let started = std::time::Instant::now();
        match setup_detect::bounded_for(&argv, Duration::from_secs(60)) {
            Ok(_) => {
                let ms = started.elapsed().as_millis() as u64;
                if !self.quiet {
                    term_line(self.raw, &format!("{harness} passed in {ms} ms."));
                }
                Probe::Pass { ms }
            }
            Err(e) => {
                let why = probe_reason(&e);
                if !self.quiet {
                    term_line(self.raw, &format!("{harness} failed: {why}"));
                }
                Probe::Fail(why)
            }
        }
    }
}

impl Probes for RealProbes {
    fn harness_check(&mut self, harness: &str) -> Probe {
        self.spawn_probe(harness, None)
    }

    fn model_check(&mut self, harness: &str, model: &str) -> Probe {
        self.spawn_probe(harness, Some(model))
    }
}

/// Sorts the bounded runner's probe error into a class word
/// plus its own error tail. Anything the keywords miss
/// answers "unknown: <the harness's real complaint>"
/// instead of a bare "unknown". Box::leak
/// keeps Probe::Fail(&'static str) unchanged; probe_tail
/// bounds the leak.
fn probe_reason(message: &str) -> &'static str {
    let class = if message.contains("timed out") {
        "timeout"
    } else {
        let low = message.to_lowercase();
        const AUTH: [&str; 6] = [
            "unauthorized",
            "login",
            "auth",
            "token",
            "api key",
            "apikey",
        ];
        if AUTH.iter().any(|k| low.contains(k)) {
            "auth"
        } else {
            const MISSING: [&str; 6] = [
                "not found",
                "no such",
                "not on path",
                "enoent",
                "not installed",
                "command not found",
            ];
            if MISSING.iter().any(|k| low.contains(k)) {
                "not_installed"
            } else {
                "unknown"
            }
        }
    };
    let tail = probe_tail(message);
    Box::leak(format!("{class}: {tail}").into_boxed_str())
}

/// Collapses whitespace runs and keeps the last 180 chars,
/// char-safe. The bounded runner's message carries the
/// harness's own stderr, which has no length bound.
fn probe_tail(text_in: &str) -> String {
    let collapsed = text_in.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count > 180 {
        collapsed.chars().skip(count - 180).collect()
    } else {
        collapsed
    }
}

fn screens_json(state: &State) -> serde_json::Value {
    serde_json::Value::Array(
        state
            .screens
            .iter()
            .map(|(id, mark)| json!({ "id": id, "mark": mark }))
            .collect(),
    )
}

fn checks_json(state: &State) -> serde_json::Value {
    serde_json::Value::Array(
        state
            .checks
            .iter()
            .map(|(harness, result, ms)| json!({ "harness": harness, "result": result, "ms": ms }))
            .collect(),
    )
}

fn toml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The committed answers, keyed by screen id (the preset is a launch flag,
/// not an answer). A BTreeMap iterates sorted, so the file is stable across
/// identical runs and diffable.
fn answers_toml(state: &State) -> String {
    let mut out = String::new();
    for (screen, answer) in &state.answers {
        let key = toml_quote(screen);
        match answer {
            Answer::Yes => out.push_str(&format!("{key} = true\n")),
            Answer::No => out.push_str(&format!("{key} = false\n")),
            Answer::Picked(picked) => {
                let items: Vec<String> = picked.iter().map(|p| toml_quote(p)).collect();
                out.push_str(&format!("{key} = [{}]\n", items.join(", ")));
            }
            Answer::Text(text) => out.push_str(&format!("{key} = {}\n", toml_quote(text))),
        }
    }
    out
}

fn write_report(value: &serde_json::Value) {
    let _ = fs::create_dir_all(sidecar());
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    if let Err(e) = fs::write(report_path(), text) {
        eprintln!("fno do wizard: cannot write the report: {e}");
    }
}

fn refuse_word(message: &str) -> i32 {
    eprintln!("fno do wizard: {message}");
    eprintln!(
        "usage: fno do wizard [--preset aggressive|balanced|user-reviewed] [--join <profile>] [--json]"
    );
    2
}

/// Wire the fno plugin into every agent CLI on PATH. The installer leaves
/// wiring to the wizard for a person on a terminal, so every way the wizard
/// finishes runs this. Cooked mode, so the per-harness lines print as they
/// happen; under `--json` the lines ride stderr and stdout stays one report.
/// Returns the raw flag the caller's later output must honor.
fn wire_found(exe: &std::path::Path, raw: bool, json: bool) -> bool {
    if raw {
        if let Err(e) = disable_raw_mode() {
            eprintln!("fno do wizard: cannot leave raw mode: {e}");
        }
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["config", "setup", "auto-wire"]);
    if json {
        cmd.stdout(std::process::Stdio::from(io::stderr()));
    }
    if let Err(e) = cmd.status() {
        eprintln!("Wiring did not run: {e}. Run fno config setup auto-wire.");
    }
    false
}

const START_PROMPT: &str = "Which harness do you want to start with?";

/// One pick for a person with two or more start CLIs wired and no stored
/// choice. Enter takes the first. Only a terminal is asked, and a cancel
/// stores nothing.
fn ask_start_agent(raw: bool, json: bool) -> Option<setup_run::Proposal> {
    if json || !io::stdin().is_terminal() {
        return None;
    }
    let wired = super::first_step::wired_agents();
    let options = super::first_step::choices_to_ask(&wired, &super::first_step::stored_choice())?;
    flush_typeahead();
    let _raw_guard = RawGuard::enable_if(raw);
    let mut pr = TermPrompter {
        raw,
        back_live: false,
        json,
        skip: false,
    };
    let Pick::Ok(at) = pr.select("interview", START_PROMPT, &options, 0) else {
        return None;
    };
    Some(setup_run::Proposal {
        id: "interview",
        key: "agents.defaults.provider".into(),
        value: options.get(at)?.to_string(),
        scope: "global",
        reason: "the harness this person starts with".into(),
        source: "wizard",
    })
}

/// The skip door: the person pressed the skip key on some screen, or took
/// the first screen's recommended setup (`recommended`). Wire the found
/// CLIs, write the safe defaults the config does not already set, stamp the
/// done marker, and name the command that reopens the wizard. Always exit
/// 0, so the front door goes on to the mux.
fn skip_setup(exe: &std::path::Path, rid: &str, raw: bool, json: bool, recommended: bool) -> i32 {
    let terminal_raw = raw;
    let raw = wire_found(exe, raw, json);
    let mut rows = wizard::skip_defaults(&global_config_value);
    // A person who skipped asked for no questions.
    if recommended {
        rows.extend(ask_start_agent(terminal_raw, json));
    }
    if !rows.is_empty() {
        let global = crate::config_defaults::global_config_path();
        match setup_profile::backup(&global) {
            Ok(Some(path)) => term_line(
                raw,
                &format!("Backed up your config to {}.", path.display()),
            ),
            Ok(None) => {}
            Err(e) => term_line(
                raw,
                &format!("Backup failed: {e}. Setup goes on without it."),
            ),
        }
        setup_run::apply_wizard_pending(exe, &setup_run::repo_root(), rid, &rows);
    }
    write_done_marker();
    write_report(&json!({
        "status": if recommended { "recommended" } else { "skipped" },
        "run_id": rid,
        "host": "wizard",
        "files_written": rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>(),
    }));
    if !json {
        if recommended {
            println!(
                "Setup done with the recommended settings. To change them, run: fno do wizard"
            );
        } else {
            println!("You skipped setup. To go through it later, run: fno do wizard");
        }
        let next = super::first_step::for_repo();
        println!("Next step: {}", super::first_step::for_terminal(&next));
        println!("wizard-report: {}", report_path().display());
    }
    0
}

/// The first screen: every agent CLI on PATH, and one keypress to wire them
/// all with the recommended settings. `None` means nothing is on PATH, so
/// the walkthrough starts directly.
fn found_labels() -> Option<String> {
    let found: Vec<&str> = HARNESS_LIST
        .iter()
        .filter(|h| crate::setup_autowire::on_path(h.name))
        .map(|h| h.label)
        .collect();
    (!found.is_empty()).then(|| found.join(", "))
}

/// A prompt ended because the terminal read failed, not because the person
/// left: report `status: error` with the cause and the rerun command. Setup
/// changed nothing, as on a cancel.
fn read_failed(
    err: &str,
    rid: &str,
    preset_text: &Option<String>,
    join: bool,
    state: &State,
    json: bool,
) -> i32 {
    let report = json!({
        "status": "error",
        "run_id": rid,
        "host": "wizard",
        "preset": preset_text,
        "join": join,
        "skip_all": state.skip_all,
        "screens": screens_json(state),
        "checks": checks_json(state),
        "next_action": "fno do wizard",
        "files_written": [],
        "apply": serde_json::Value::Null,
        "error": format!("terminal read failed: {err}"),
    });
    write_report(&report);
    setup_run::append_setup_event(
        "wizard",
        json!({"run_id": rid, "status": "error", "error": err}),
    );
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!();
        println!("Setup stopped: it could not read a key from this terminal ({err}). Setup changed no config. Run fno do wizard to finish setup.");
        println!("wizard-report: {}", report_path().display());
    }
    1
}

/// The entry point behind `fno do wizard`. Exit codes: 0 finished, 1 the
/// terminal read failed, 130 the person cancelled, 2 refused (bad flag, no
/// terminal, stale lock, bad profile). Plain mode ends with the
/// `wizard-report: ` sentinel so a pane host can wait for one pattern;
/// `--json` ends with one JSON report.
pub fn run(tail: &[OsString]) -> i32 {
    run_inner(tail, false)
}

/// The bare-`fno` gate's run: a cancel prints nothing here, because the gate
/// prints the one line that names `fno do wizard`.
pub fn run_first_run() -> i32 {
    run_inner(&[], true)
}

fn run_inner(tail: &[OsString], quiet_cancel: bool) -> i32 {
    let mut preset_text: Option<String> = None;
    let mut join_file: Option<String> = None;
    let mut json = false;
    let mut it = tail.iter();
    while let Some(a) = it.next() {
        let word = a.to_string_lossy();
        if word == "--json" {
            json = true;
        } else if word == "--help" || word == "-h" {
            println!("{USAGE}");
            return 0;
        } else if let Some(v) = word.strip_prefix("--preset=") {
            preset_text = Some(v.to_string());
        } else if word == "--preset" {
            match it.next() {
                Some(v) => preset_text = Some(v.to_string_lossy().into_owned()),
                None => return refuse_word("--preset needs aggressive, balanced or user-reviewed"),
            }
        } else if let Some(v) = word.strip_prefix("--join=") {
            join_file = Some(v.to_string());
        } else if word == "--join" {
            match it.next() {
                Some(v) => join_file = Some(v.to_string_lossy().into_owned()),
                None => return refuse_word("--join needs a profile file path"),
            }
        } else {
            return refuse_word(&format!("unknown flag {word}"));
        }
    }
    let preset = match &preset_text {
        None => None,
        Some(word) => match parse_preset(word) {
            Some(p) => Some(p),
            None => return refuse_word("--preset takes aggressive, balanced or user-reviewed"),
        },
    };
    if join_file.as_deref() == Some("-") {
        return refuse_word(
            "the wizard reads a terminal on stdin; pass a profile file path, not -",
        );
    }

    // Preflight: a person must be on stdin. Without a terminal the raw
    // prompts would read EOF forever, so refuse with the unattended door
    // spelled out. This one refusal writes the report; the flag and lock
    // refusals above write nothing.
    if !io::stdin().is_terminal() {
        write_report(&json!({
            "status": "refused",
            "run_id": setup_run::run_id(),
            "host": "wizard",
            "preset": preset_text,
            "join": join_file.is_some(),
            "skip_all": false,
            "screens": [],
            "checks": [],
            "next_action": serde_json::Value::Null,
            "files_written": [],
            "apply": serde_json::Value::Null,
            "refused": "stdin is not a terminal",
        }));
        println!("Setup needs a terminal where a person types.");
        println!("To set up a machine with no person present, run: fno config setup run --dry-run --json");
        return 2;
    }

    // A join profile validates before anything runs: a bad file must not
    // leave a running report behind. The diff banner always prints so the
    // person sees what joining would change before the first question.
    let profile_join = match &join_file {
        None => None,
        Some(path) => {
            let profile = match setup_profile::load_profile(path) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("fno do wizard: --join {path}: {e}");
                    return 2;
                }
            };
            let here = match setup_profile::here_config() {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("fno do wizard: the global config does not parse: {e}");
                    return 2;
                }
            };
            let (rows, secrets) = setup_profile::diff(&profile, &here);
            // JSON stdout stays parseable: the join preview rides stderr.
            let banner =
                setup_profile::format_diff(&rows, secrets, &profile.host, &profile.exported_at);
            if json {
                eprintln!("{banner}");
            } else {
                println!("{banner}");
            }
            Some((profile, rows))
        }
    };

    if let Err(e) = fs::create_dir_all(sidecar()) {
        eprintln!("fno do wizard: cannot create {}: {e}", sidecar().display());
        return 2;
    }
    let _lock = match LockGuard::take(lock_path()) {
        Ok(l) => l,
        Err(()) => return 2,
    };

    let raw = io::stdout().is_terminal() && std::env::var_os("CI").is_none() && !json;
    let _raw_guard = RawGuard::enable_if(raw);
    let rid = setup_run::run_id();
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fno"));
    write_report(&json!({
        "status": "running",
        "run_id": rid,
        "host": "wizard",
        "preset": preset_text,
        "join": join_file.is_some(),
        "skip_all": false,
        "screens": [],
        "checks": [],
        "next_action": serde_json::Value::Null,
        "files_written": [],
        "apply": serde_json::Value::Null,
    }));

    let mut state = State::new(preset, real_detect(), join_file.is_some());
    let mut pr = TermPrompter {
        raw,
        back_live: false,
        json,
        skip: false,
    };
    let mut pb = RealProbes {
        exe: exe.clone(),
        raw,
        quiet: json,
    };
    flush_typeahead();
    // A preset or a join profile already chose the walkthrough.
    let first = match found_labels() {
        Some(found) if preset_text.is_none() && join_file.is_none() && !json => Some(pr.select(
            "recommended",
            &format!("fno found: {found}"),
            &[
                "Wire them all with the recommended settings",
                "Walk me through the setup",
            ],
            0,
        )),
        _ => None,
    };
    if let Some(Pick::Ok(0)) = first {
        return skip_setup(&exe, &rid, raw, json, true);
    }
    let cancelled = match first {
        Some(Pick::Cancel) => true,
        _ => loop {
            pr.back_live = state.back_allowed();
            match wizard::step(&mut state, &mut pr, &mut pb) {
                Next::Forward | Next::Back => continue,
                Next::Cancel => break true,
                Next::SkipToDone | Next::Done => break false,
            }
        },
    };

    if cancelled && pr.skip {
        return skip_setup(&exe, &rid, raw, json, false);
    }

    if cancelled {
        if let Some(err) = READ_ERROR.get() {
            return read_failed(err, &rid, &preset_text, join_file.is_some(), &state, json);
        }
        let cancelled_report = json!({
            "status": "cancelled",
            "run_id": rid,
            "host": "wizard",
            "preset": preset_text,
            "join": join_file.is_some(),
            "skip_all": state.skip_all,
            "screens": screens_json(&state),
            "checks": checks_json(&state),
            "next_action": serde_json::Value::Null,
            "files_written": [],
            "apply": serde_json::Value::Null,
        });
        write_report(&cancelled_report);
        setup_run::append_setup_event(
            "wizard",
            json!({
                "run_id": rid,
                "status": "cancelled",
                "preset": preset_text,
                "join": join_file.is_some(),
                "skip_all": state.skip_all,
                "screens": state.screens.len(),
                "checks": state.checks.len(),
            }),
        );
        if !json && !quiet_cancel {
            println!();
            println!("You cancelled setup. Setup changed no config.");
        }
        if !quiet_cancel {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&cancelled_report).unwrap_or_default()
                );
            } else {
                println!("wizard-report: {}", report_path().display());
            }
        }
        return 130;
    }

    // Apply through the run lanes. The join lane backs up and restores
    // inside `step_join`; on the wizard's own rows the host backs up the
    // global config first, because the wizard is the only writer here.
    let skip = state.skip_all;
    // The quota offer's exchange runs here, outside the pure flow: the
    // redirect code is a credential and the screen walk never reads a secret.
    if let Some(wizard::Answer::Yes) = state.answers.get("github-app") {
        match wizard::github_app_round_trip(&mut pr) {
            wizard::RoundTrip::Created {
                app_id,
                installation_pin,
            } => {
                state
                    .answers
                    .insert("github-app", wizard::Answer::Text(app_id));
                if let Some(pin) = installation_pin {
                    state
                        .answers
                        .insert("github-app-pin", wizard::Answer::Text(pin));
                }
            }
            _ => {
                state.answers.insert("github-app", wizard::Answer::No);
            }
        }
    }
    let rows = wizard::pending(&state);
    let mut apply_join = serde_json::Value::Null;
    let mut apply_wizard = serde_json::Value::Null;
    if !skip {
        if let Some((profile, diff_rows)) = &profile_join {
            apply_join = setup_run::apply_wizard_join(&exe, profile, diff_rows, &rid);
        }
        let rows = wizard::confirm_overwrites(&mut pr, rows, &global_config_value);
        // A failed read at the overwrite prompt lands as a decline; report
        // the error instead of a finished run that silently dropped rows.
        if let Some(err) = READ_ERROR.get() {
            return read_failed(err, &rid, &preset_text, join_file.is_some(), &state, json);
        }
        if !rows.is_empty() {
            let global = crate::config_defaults::global_config_path();
            match setup_profile::backup(&global) {
                Ok(Some(path)) => term_line(
                    raw,
                    &format!("Backed up your config to {}.", path.display()),
                ),
                Ok(None) => {}
                Err(e) => term_line(
                    raw,
                    &format!("Backup failed: {e}. Setup goes on without it."),
                ),
            }
            apply_wizard =
                setup_run::apply_wizard_pending(&exe, &setup_run::repo_root(), &rid, &rows);
        }
    }
    // The apply ran before wiring, so its fallback line names no agent.
    let unwired = super::first_step::for_repo();
    wire_found(&exe, raw, json);
    if !skip {
        if let Some(row) = ask_start_agent(raw, json) {
            setup_run::apply_wizard_pending(&exe, &setup_run::repo_root(), &rid, &[row]);
        }
    }

    let next_action = apply_wizard
        .get("next_action")
        .and_then(|v| v.as_str())
        .or_else(|| apply_join.get("next_action").and_then(|v| v.as_str()))
        .filter(|next| *next != unwired)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if skip {
                "install or log in to one harness, then rerun: fno do wizard".to_string()
            } else {
                super::first_step::for_repo()
            }
        });

    let answers_file = answers_path();
    let mut files: Vec<String> = Vec::new();
    match fs::write(&answers_file, answers_toml(&state)) {
        Ok(()) => files.push(answers_file.display().to_string()),
        Err(e) => eprintln!(
            "fno do wizard: cannot write {}: {e}",
            answers_file.display()
        ),
    }
    // Finished (or skipped): the bare-`fno` gate reads this marker, so the
    // wizard never fires twice. A cancelled or refused run never reaches
    // this line, so the next bare `fno` offers the wizard again.
    write_done_marker();
    let report_file = report_path();
    files.push(report_file.display().to_string());

    let report = setup_profile::redact(&json!({
        "status": "finished",
        "run_id": rid,
        "host": "wizard",
        "preset": preset_text,
        "join": join_file.is_some(),
        "skip_all": skip,
        "screens": screens_json(&state),
        "checks": checks_json(&state),
        "next_action": next_action.clone(),
        "files_written": files,
        "apply": { "join": apply_join, "wizard": apply_wizard },
    }));
    if let Err(e) = fs::write(
        &report_file,
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    ) {
        eprintln!("fno do wizard: cannot write {}: {e}", report_file.display());
    }

    setup_run::append_setup_event(
        "wizard",
        json!({
            "run_id": rid,
            "status": "finished",
            "preset": preset_text,
            "join": join_file.is_some(),
            "skip_all": skip,
            "screens": state.screens.len(),
            "checks": state.checks.len(),
        }),
    );

    if !json {
        println!();
        println!("Setup finished.");
        println!(
            "Next step: {}",
            super::first_step::for_terminal(&next_action)
        );
        println!("Report file:  {}", report_file.display());
        println!("Answers file: {}", answers_file.display());
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("wizard-report: {}", report_file.display());
    }
    0
}

#[cfg(test)]
mod configured_machine_tests {
    use super::*;

    #[test]
    fn a_machine_with_config_or_an_old_marker_is_never_first_run() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!machine_configured_in(dir.path()));
        fs::write(dir.path().join("config.toml"), "# only a comment\n\n").unwrap();
        assert!(!machine_configured_in(dir.path()));
        fs::write(
            dir.path().join("config.toml"),
            "[auto_merge]\nenabled = true\n",
        )
        .unwrap();
        assert!(machine_configured_in(dir.path()));

        let marker_only = tempfile::tempdir().unwrap();
        fs::create_dir_all(marker_only.path().join("sidecar")).unwrap();
        fs::write(marker_only.path().join("sidecar").join("setup-done"), "x").unwrap();
        assert!(machine_configured_in(marker_only.path()));
    }
}

#[cfg(test)]
mod done_marker_tests {
    use super::*;

    #[test]
    fn the_first_run_gate_reads_one_marker_path() {
        let dir = tempfile::tempdir().unwrap();
        let marker = done_marker_in(dir.path());
        assert_eq!(marker, dir.path().join("db/sidecar/wizard-done"));
        // No marker: the gate fires. After a finished wizard writes it,
        // the gate stands down.
        assert!(first_run_needed_in(dir.path()));
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "fno 1.2.3 stamp").unwrap();
        assert!(!first_run_needed_in(dir.path()));
    }
}

#[cfg(test)]
mod physical_rows_tests {
    use super::physical_rows;

    /// A drawn block's height is physical terminal
    /// rows, not logical lines.
    #[test]
    fn counts_terminal_rows_not_logical_lines() {
        // A short line occupies one row.
        assert_eq!(physical_rows("fno found: claude code", 80), 1);
        // A 105-char preset option wraps into two rows at width 80.
        assert_eq!(physical_rows(&"a".repeat(105), 80), 2);
        // Exactly full width is one row: the trailing \r\n ends the
        // line before the cursor wraps.
        assert_eq!(physical_rows(&"b".repeat(80), 80), 1);
        // Degenerate width answers 1.
        assert_eq!(physical_rows("c", 0), 1);
    }
}

#[cfg(test)]
mod found_harnesses_tests {
    use super::found_harnesses;

    /// The wizard's harness vec models found machines: a row whose binary
    /// is not on PATH never enters it, and neither does an unknown name.
    #[test]
    fn keeps_only_rows_with_the_binary_on_path() {
        let rows = vec![
            serde_json::json!({"name": "claude", "on_path": true}),
            serde_json::json!({"name": "gemini", "on_path": false}),
            serde_json::json!({"name": "not-a-harness", "on_path": true}),
        ];
        let found = found_harnesses(&rows);
        let [only] = found.as_slice() else {
            panic!("expected one found harness, got {:?}", found);
        };
        assert_eq!(only.name, "claude");
        assert_eq!(only.by, "on PATH");
    }
}
