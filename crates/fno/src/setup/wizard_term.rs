//! The wizard's terminal host: `fno do wizard`.
//!
//! A person at a terminal answers the pure flow in [crate::wizard] through
//! raw-mode keys when stdin is a tty, and through plain numbered lines
//! otherwise (a pane host piping stdin, for one). This file reads the flags,
//! prints, and asks; [crate::setup_host] owns the run itself. A refusal at
//! the flag line or the lock writes nothing; a refusal at the stdin gate
//! writes `status: refused` and nothing else.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};

use crossterm::cursor::MoveUp;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::queue;
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size, Clear, ClearType};
use serde_json::json;

pub use crate::setup_host::first_run_needed;
use crate::setup_host::{self, Cancel, Check, End, Host, Run, Summary, Way, WireOut};
use crate::setup_messaging::{Ask, TermAsk};
use crate::setup_profile;
use crate::setup_run::{self, ApplyHost};
use crate::wizard::{Conf, Hidden, Pick, Preset, Prompter, State, Ticks};

const USAGE: &str = "Usage: fno do wizard [--preset aggressive|balanced|user-reviewed] [--join <profile>] [--json]
Interactive onboarding: asks, probes one harness until one works, then applies through the same lanes as fno config setup run. Needs a terminal on stdin; an unattended machine uses fno config setup run --dry-run --json.";

/// Below this many options a filter input is noise; a list that long earns
/// the `/`-free always-on search line.
const SEARCH_MIN: usize = 12;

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
    _guard: Option<RawGuard>,
}

impl ApplyHost for TermPrompter {
    fn ask(&mut self) -> Box<dyn Ask + '_> {
        Box::new(TermAsk::new())
    }
}

impl Host for TermPrompter {
    fn opened(&mut self) {
        self._guard = Some(RawGuard::enable_if(self.raw));
        flush_typeahead();
    }

    fn at(&mut self, state: &State) {
        self.back_live = state.back_allowed();
    }

    fn checks(&self) -> Box<dyn Fn(Check<'_>)> {
        let (raw, quiet) = (self.raw, self.json);
        Box::new(move |check| {
            if quiet {
                return;
            }
            let line = match check {
                Check::Started { harness, model } => {
                    let with = model.map(|m| format!(" {m}")).unwrap_or_default();
                    format!("Testing {harness}{with} ...")
                }
                Check::Passed { harness, ms } => format!("{harness} passed in {ms} ms."),
                Check::Failed { harness, why } => format!("{harness} failed: {why}"),
            };
            term_line(raw, &line);
        })
    }

    /// The installers print as they go, so the terminal leaves raw mode for
    /// good here.
    fn wiring(&mut self) -> WireOut {
        self.cooked();
        if self.json {
            WireOut::Stderr
        } else {
            WireOut::Stdout
        }
    }

    fn line(&mut self, text: &str) {
        term_line(self.raw, text);
    }

    fn skip_asked(&self) -> bool {
        self.skip
    }

    fn unread(&self) -> Option<String> {
        READ_ERROR.get().cloned()
    }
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
    fn cooked(&mut self) {
        self.raw = false;
        self._guard = None;
    }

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

fn refuse_word(message: &str) -> i32 {
    eprintln!("fno do wizard: {message}");
    eprintln!(
        "usage: fno do wizard [--preset aggressive|balanced|user-reviewed] [--join <profile>] [--json]"
    );
    2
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
        setup_host::write_report(&json!({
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

    let raw = io::stdout().is_terminal() && std::env::var_os("CI").is_none() && !json;
    let mut host = TermPrompter {
        raw,
        back_live: false,
        json,
        skip: false,
        _guard: None,
    };
    let end = setup_host::run(
        &mut host,
        &Run {
            fno: std::env::current_exe().unwrap_or_else(|_| "fno".into()),
            root: Some(setup_run::repo_root()),
            cancel: Cancel::default(),
            preset,
            join: profile_join
                .as_ref()
                .map(|(profile, rows)| (profile, rows.as_slice())),
            // A preset or a join profile already chose the walkthrough.
            offer: preset.is_none() && join_file.is_none() && !json,
        },
    );
    host.cooked();
    let print_report = |report: &serde_json::Value| {
        println!(
            "{}",
            serde_json::to_string_pretty(report).unwrap_or_default()
        );
    };
    let report_file = setup_host::report_path();
    match end {
        End::Finished(done) => {
            if !json {
                print_summary(&done);
                println!("wizard-report: {}", report_file.display());
            } else if done.way == Way::Walked {
                print_report(&done.report);
            }
            0
        }
        End::Cancelled(_) if quiet_cancel => 130,
        End::Cancelled(report) => {
            if json {
                print_report(&report);
            } else {
                println!();
                println!("You cancelled setup. Setup changed no config.");
                println!("wizard-report: {}", report_file.display());
            }
            130
        }
        End::Unread { why, report } => {
            if json {
                print_report(&report);
            } else {
                println!();
                println!("Setup stopped: it could not read a key from this terminal ({why}). Setup changed no config. Run fno do wizard to finish setup.");
                println!("wizard-report: {}", report_file.display());
            }
            1
        }
        End::Busy(pid) => {
            eprintln!("Another setup run is live (process {pid}). Setup stops here.");
            2
        }
        End::NoFile { path, why } => {
            eprintln!("fno do wizard: cannot write {}: {why}", path.display());
            2
        }
    }
}

fn print_summary(done: &Summary) {
    match done.way {
        Way::Recommended => {
            println!("Setup done with the recommended settings. To change them, run: fno do wizard")
        }
        Way::Skipped => {
            println!("You skipped setup. To go through it later, run: fno do wizard");
        }
        Way::Walked => {
            println!();
            println!("Setup finished.");
            println!("Next step: {}", done.next);
            println!("Report file:  {}", done.report_file.display());
            if let Some(answers) = &done.answers_file {
                println!("Answers file: {}", answers.display());
            }
        }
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
