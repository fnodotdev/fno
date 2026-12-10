//! The shell-runner script doors. `bash script.sh` and `bash <<'EOF'` hand a
//! script body to a shell without it ever appearing at command position, so
//! the segment gates never see a push inside. expand() reads what the runner
//! will execute and parses it as more command segments for the same gates.
//!
//! The hook runs before the command, so it walks the segments in order the
//! way the shell will: a `cd` moves the base of a relative script path, a
//! `NAME=value` names a script path, and a writer (`cat > s.sh <<EOF`,
//! `cp a.sh s.sh`) supplies the text a later `bash s.sh` runs. A script that
//! does not exist and that nothing writes runs nothing, so it allows unless
//! the command's own text holds a push.
//!
//! The guard-diet ruling (refuse nothing harmless): the door refuses only
//! what it can read showing a protected push or --no-verify. A script whose
//! text the guard cannot get (a download, a variable it cannot resolve, a
//! binary, a piped stdin, a chain nested past the cap) WARNS and proceeds.

use super::git_gate::is_a_push;
use super::segments::{self, base_lower, Segment};
use super::Ctx;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A script beyond this size is not a realistic agent action; refusing it
/// is fail-closed and caps the hook's read cost.
const MAX_SCRIPT_BYTES: u64 = 1 << 20;
/// A chain deeper than this is adversarial: refuse, never follow.
const MAX_DEPTH: usize = 3;

/// The guard diet's warn-and-proceed yield: the segments the doors parsed,
/// plus what they could not read. A warning surfaces only when no gate
/// refuses.
#[derive(Default)]
pub(super) struct Expanded {
    pub segments: Vec<Segment>,
    /// The script each of `segments` was read from, index for index.
    pub origins: Vec<String>,
    pub warnings: Vec<String>,
}

/// What one runner segment contributed: nothing, a readable script, an
/// unreadable script (label + why: a warning at the top level, a silent
/// skip nested, since the enclosing readable text is gated), or a refusal
/// (readable text shows a push).
enum Runner {
    None,
    Text(String, String),
    Warn(String, String),
    Refuse(Refusal),
}

/// The refusal text a script door blocks with, newtyped so this module adds
/// no string-error surface (R6: that pattern is shrink-only per crate).
pub(super) struct Refusal(pub String);

impl From<Refusal> for String {
    fn from(r: Refusal) -> String {
        r.0
    }
}

/// Every segment the runner segments hide, in execution order, plus the
/// unreadable-script warnings. `Err` is a refusal: some readable text shows
/// a push, the only refusing fact this door reports.
pub(super) fn expand(command: &str, segs: &[Segment], ctx: &Ctx) -> Result<Expanded, Refusal> {
    let mut out = Expanded::default();
    visit(command, segs, ctx, &ctx.cwd, 0, &mut out)?;
    Ok(out)
}

/// What a writer in the same command puts at a path.
#[derive(Clone)]
enum Source {
    /// Text the guard can read: a heredoc body or a copied file.
    Text(String),
    /// A writer whose output the guard cannot read, by its command text.
    Opaque(String),
}

/// The shell state one command builds up as its segments run in order.
struct Walk {
    /// None after a `cd` the guard cannot resolve.
    cwd: Option<PathBuf>,
    /// None marks a name assigned a value the guard cannot resolve.
    vars: HashMap<String, Option<String>>,
    written: Vec<(PathBuf, Source)>,
    heredocs: Vec<(String, String)>,
    /// Segments outside `$( ... )`: only these change cwd and variables.
    top: Vec<Segment>,
}

impl Walk {
    fn new(command: &str, cwd: &Path) -> Self {
        Walk {
            cwd: Some(cwd.to_path_buf()),
            vars: HashMap::new(),
            written: Vec::new(),
            heredocs: segments::heredoc_writes(command),
            top: segments::top_level_segments(command),
        }
    }

    /// `$NAME` and `${NAME}` from this command's assignments, `$PWD`, then
    /// the hook's environment. None when any expansion stays unresolved.
    fn expand_vars(&self, raw: &str) -> Option<String> {
        static VAR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = VAR.get_or_init(|| {
            regex::Regex::new(r"\$(?:\{([A-Za-z_][A-Za-z0-9_]*)\}|([A-Za-z_][A-Za-z0-9_]*))")
                .expect("static regex")
        });
        if raw.contains("$(") || raw.contains('`') {
            return None;
        }
        let mut unresolved = false;
        let text = re.replace_all(raw, |caps: &regex::Captures| {
            let name = caps
                .get(1)
                .or_else(|| caps.get(2))
                .map_or("", |m| m.as_str());
            let value = match self.vars.get(name) {
                Some(v) => v.clone(),
                None if name == "PWD" => self.cwd.as_ref().map(|p| p.display().to_string()),
                None => std::env::var(name).ok(),
            };
            value.unwrap_or_else(|| {
                unresolved = true;
                String::new()
            })
        });
        (!unresolved && !text.contains('$')).then(|| text.into_owned())
    }

    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        let text = self.expand_vars(raw)?;
        let path = match text.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var("HOME").ok()?).join(rest),
            None => PathBuf::from(text),
        };
        if path.is_absolute() {
            Some(path)
        } else {
            self.cwd.as_ref().map(|cwd| cwd.join(path))
        }
    }

    fn written_to(&self, path: &Path) -> Option<&Source> {
        self.written
            .iter()
            .rev()
            .find(|(p, _)| p == path)
            .map(|(_, s)| s)
    }

    /// Fold one segment's effect on the shell state the later segments see.
    fn observe(&mut self, seg: &Segment) {
        let (argv, assignments) = segments::effective_argv_and_assignments(seg);
        let base0 = argv.first().map(|t| base_lower(t)).unwrap_or_default();
        let top = self.top.contains(seg);
        if top && argv.is_empty() {
            self.assign(&assignments);
        } else if top && base0 == "export" {
            self.assign(argv.get(1..).unwrap_or_default());
        } else if top && base0 == "cd" {
            let target = argv
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-') || *a == "-");
            self.cwd = match target.map(String::as_str) {
                None => std::env::var("HOME").ok().map(PathBuf::from),
                Some("-") => None,
                Some(t) => self.resolve(t),
            };
        }
        if let Some(target) = segments::write_target(seg) {
            let source = match self.heredocs.iter().position(|(t, _)| *t == target) {
                Some(at) => Source::Text(self.heredocs.remove(at).1),
                None => Source::Opaque(seg.join(" ")),
            };
            self.record(&target, source);
        }
        if ["cp", "mv", "install"].contains(&base0.as_str()) {
            let files: Vec<&String> = argv
                .iter()
                .skip(1)
                .filter(|a| !a.starts_with('-'))
                .collect();
            if let [src, dst] = files.as_slice() {
                let src_path = self.resolve(src);
                let source = match src_path.as_deref().and_then(|p| self.written_to(p)) {
                    Some(s) => s.clone(),
                    None => match src_path.as_deref().map(read_script) {
                        Some(Ok(text)) => Source::Text(text),
                        _ => Source::Opaque(seg.join(" ")),
                    },
                };
                let dst_path = self.resolve(dst).map(|d| {
                    match (d.is_dir(), Path::new(src.as_str()).file_name()) {
                        (true, Some(name)) => d.join(name),
                        _ => d,
                    }
                });
                if let Some(d) = dst_path {
                    self.written.push((d, source));
                }
            }
        }
        if base0 == "curl" || base0 == "wget" {
            let out_flag = argv
                .iter()
                .position(|a| ["-o", "-O", "--output", "--output-document"].contains(&a.as_str()));
            if let Some(target) = out_flag.and_then(|at| argv.get(at + 1)) {
                self.record(target, Source::Opaque(seg.join(" ")));
            }
        }
    }

    fn assign(&mut self, assignments: &[String]) {
        for a in assignments {
            if let Some((name, value)) = a.split_once('=') {
                let value = self.expand_vars(value);
                self.vars.insert(name.to_string(), value);
            }
        }
    }

    fn record(&mut self, target: &str, source: Source) {
        if let Some(path) = self.resolve(target) {
            self.written.push((path, source));
        }
    }
}

/// Follow the runner segments of `segs`, reading each script they would
/// execute and parsing its lines as command segments. `command` is the text
/// heredoc bodies are read from at this level.
fn visit(
    command: &str,
    segs: &[Segment],
    ctx: &Ctx,
    cwd: &Path,
    depth: usize,
    out: &mut Expanded,
) -> Result<(), Refusal> {
    if depth > MAX_DEPTH {
        let why = format!("script chain nests more than {MAX_DEPTH} shells deep");
        if could_push(command) {
            return Err(refusal(command, "<chain>", &why));
        }
        out.warnings.push(warn_line("<chain>", &why));
        return Ok(());
    }
    let mut walk = Walk::new(command, cwd);
    for seg in segs {
        let found = runner_script(command, seg, &walk);
        walk.observe(seg);
        match found {
            Runner::None => {}
            Runner::Warn(label, why) => {
                // A nested helper the door cannot read (a variable the
                // script assigns at run time, a binary) carries no readable
                // text, and the enclosing script's own lines are gated, so
                // it skips silently; the outermost door warns.
                if depth == 0 {
                    out.warnings.push(warn_line(&label, &why));
                }
            }
            Runner::Refuse(r) => return Err(r),
            Runner::Text(text, label) => {
                let inner = parse_script_text(command, &label, &text)?;
                out.segments.extend(inner.iter().cloned());
                out.origins.extend(std::iter::repeat_n(label, inner.len()));
                if !inner.is_empty() {
                    let child_cwd = walk.cwd.clone().unwrap_or_else(|| ctx.cwd.clone());
                    visit(&text, &inner, ctx, &child_cwd, depth + 1, out)?;
                }
            }
        }
    }
    Ok(())
}

/// The script text a runner segment will execute with the label the refusal
/// names it by (its path, or a stdin form), or None. `bash -c` strings are
/// excluded: effective_argv already re-tokenizes them, so argv[0] is the
/// inner command, never the runner.
fn runner_script(command: &str, seg: &Segment, walk: &Walk) -> Runner {
    let argv = segments::effective_argv(seg);
    let Some(base0) = argv.first().map(|t| base_lower(t)) else {
        return Runner::None;
    };
    if !segments::SHELL_RUNNERS.contains(&base0.as_str()) {
        return Runner::None;
    }
    // First non-flag token after the runner is the script; `<` names a
    // stdin script instead. `-c` strings are not files.
    let list: Vec<&String> = argv.iter().skip(1).collect();
    let mut file: Option<&String> = None;
    let mut herestring: Option<&String> = None;
    let mut modes = Modes::default();
    let mut i = 0;
    while i < list.len() {
        let Some(tok) = list.get(i).copied() else {
            break;
        };
        if segments::is_dash_c(tok) {
            i += 2;
            continue;
        }
        if let Some(width) = segments::runner_option_width(tok) {
            modes.observe(tok, list.get(i + 1).map(|v| v.as_str()));
            i += width;
            continue;
        }
        if tok == "<" {
            file = list.get(i + 1).copied();
            break;
        }
        if tok == "<<" {
            // Heredoc stdin: the body is the script; stop scanning so the
            // delimiter word never reads as a file.
            break;
        }
        if tok == "<<<" {
            herestring = list.get(i + 1).copied();
            break;
        }
        file = Some(tok);
        break;
    }
    if modes.noexec && !modes.interactive {
        return Runner::None;
    }
    if let Some(body) = herestring {
        return Runner::Text(body.clone(), "<herestring>".to_string());
    }
    let Some(path) = file else {
        // Bare runner: a heredoc stdin is its script. `-c` never lands here.
        let bodies = segments::heredoc_bodies(command);
        if !bodies.is_empty() {
            return Runner::Text(bodies.join("\n"), "<heredoc>".to_string());
        }
        // No heredoc: a piped stdin is the only remaining script source,
        // and its text never appears in the command. The readable command
        // text showing a push refuses; anything else warns and proceeds.
        if segments::pipe_fed_texts(command)
            .iter()
            .any(|t| *t == seg.join(" "))
        {
            // The readable command text showing a push refuses (a pipe
            // would carry it past the gate); anything else warns.
            if could_push(command) {
                return Runner::Refuse(piped_refusal(command));
            }
            return Runner::Warn(
                "<stdin>".to_string(),
                "is fed to the runner by a pipe, so its text never appears in the command"
                    .to_string(),
            );
        }
        return Runner::None;
    };
    let Some(full) = walk.resolve(path) else {
        let why = if walk.expand_vars(path).is_none() {
            "names its path through a variable or substitution the guard cannot resolve. \
             Assign the path in this same command, or spell it out"
        } else {
            "is relative to a `cd` target the guard cannot resolve. Spell the directory out, \
             or give the script an absolute path"
        };
        return decide(command, path, why);
    };
    runner_file(command, path, &full, walk)
}

/// The runner options that decide whether the script runs at all. `-n`
/// (or `-o noexec`) reads the script and executes nothing, so nothing in it
/// can push; an interactive shell (`-i`) ignores noexec.
#[derive(Default)]
struct Modes {
    noexec: bool,
    interactive: bool,
}

impl Modes {
    fn observe(&mut self, tok: &str, value: Option<&str>) {
        let (on, flags) = match (tok.strip_prefix('-'), tok.strip_prefix('+')) {
            (Some(f), _) if !f.starts_with('-') => (true, f),
            (_, Some(f)) => (false, f),
            _ => return,
        };
        if flags.contains('n') {
            self.noexec = on;
        }
        if flags.contains('i') {
            self.interactive = on;
        }
        if flags == "o" && value == Some("noexec") {
            self.noexec = on;
        }
    }
}

/// The file-path tail of [`runner_script`]: the walk resolved the script's
/// path, so its writer, its presence, or its text decides the verdict.
fn runner_file(command: &str, path: &str, full: &Path, walk: &Walk) -> Runner {
    let label = path.to_string();
    match walk.written_to(full) {
        Some(Source::Text(text)) => return Runner::Text(text.clone(), label),
        Some(Source::Opaque(writer)) => {
            return decide(
                command,
                path,
                &format!(
                    "is written in this same command by `{writer}`, whose output the guard \
                     cannot read. Write it in one call and run it in the next"
                ),
            )
        }
        None => {}
    }
    if !full.exists() {
        // A missing script runs nothing: bash fails on it. Only a push in
        // this command's own text, which an unseen writer could put into
        // the script, keeps the refusal. A writer must name the path, so a
        // path the text names once (the runner) has no writer to follow,
        // unless a variable or substitution could spell it another way.
        let writer_may_name_it = command.matches(path).count() > 1 || command.contains(['$', '`']);
        if could_push(command) && writer_may_name_it {
            return Runner::Refuse(refusal(
                command,
                path,
                "does not exist yet, and this command's own text holds a push that a writer \
                 the guard cannot follow may put into it. Write the script in one call and \
                 run it in the next",
            ));
        }
        return Runner::None;
    }
    match read_script(full) {
        Ok(text) => Runner::Text(text, label),
        Err(why) => decide(command, path, &why.why()),
    }
}

/// The guard-diet split for one unreadable script: the readable command
/// text showing a push refuses; anything else warns and proceeds.
fn decide(command: &str, script: &str, why: &str) -> Runner {
    if could_push(command) {
        Runner::Refuse(refusal(command, script, why))
    } else {
        Runner::Warn(script.to_string(), why.to_string())
    }
}

/// Why a script file's text could not be read. Typed because the crate's
/// string error count is shrink-only (docs/rust-style.md R6); `why` spells
/// the sentence the refusal or warning names the script by.
enum ReadWhy {
    Io(std::io::Error),
    NotAFile,
    TooLarge,
    Binary,
}

impl ReadWhy {
    fn why(self) -> String {
        match self {
            Self::Io(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    "does not exist".to_string()
                } else {
                    format!("unreadable ({e})")
                }
            }
            Self::NotAFile => "is not a regular file".to_string(),
            Self::TooLarge => "is larger than the guard's 1 MiB read cap".to_string(),
            Self::Binary => "contains NUL bytes (binary)".to_string(),
        }
    }
}

/// Read the script file. `Err` carries the why; the caller decides between
/// a refusal (the command text holds a push) and warn-and-proceed.
fn read_script(full: &Path) -> Result<String, ReadWhy> {
    let meta = std::fs::metadata(full).map_err(ReadWhy::Io)?;
    if !meta.is_file() {
        return Err(ReadWhy::NotAFile);
    }
    if meta.len() > MAX_SCRIPT_BYTES {
        return Err(ReadWhy::TooLarge);
    }
    let bytes = std::fs::read(full).map_err(ReadWhy::Io)?;
    if bytes.contains(&0u8) {
        return Err(ReadWhy::Binary);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Parse script text as command segments. Text that parses as unbalanced is
/// judged by the fallback: a `git push` word pair refuses, otherwise allow -
/// the guard exists for the protected-branch push, and a script whose only
/// git lines are read-only (`git rev-parse`) must pass. The refusal names
/// the real command and the script location, never the raw body.
fn parse_script_text(command: &str, label: &str, text: &str) -> Result<Vec<Segment>, Refusal> {
    match segments::command_segments(text) {
        Ok(inner) => Ok(inner),
        Err(_) => {
            if could_push(text) {
                Err(refusal(command, label, "cannot be parsed as shell text"))
            } else {
                Ok(Vec::new())
            }
        }
    }
}

/// The fallback's push read at text level. Quote characters drop before the
/// match, so a spliced spelling (`git 'pu'sh`) in a script the parser cannot
/// read still refuses: bash joins `'pu'` and `sh` into one word the raw-text
/// regex never sees. A quoted prose mention refuses too, which is the cheap
/// direction for an unreadable script.
fn could_push(text: &str) -> bool {
    let stripped: String = text.chars().filter(|c| *c != '\'' && *c != '"').collect();
    is_a_push(&stripped)
}

fn refusal(command: &str, script: &str, why: &str) -> Refusal {
    Refusal(format!(
        "🚫 BLOCKED: the script this command would run cannot be gated\n\nCommand: {command}\n\n\
         Script: {script}\nReason: {why}\n\n\
         A shell runner on a script file must let the guard read the script, so the \
         protected-branch push gate can see every line it executes. No marker opens this \
         door: write the script where the guard can read it, or run the steps as typed commands."
    ))
}

/// The warn-and-proceed line an unreadable script produces. It surfaces
/// only when no gate refuses.
fn warn_line(label: &str, why: &str) -> String {
    format!("fno script door: `{label}` {why}; proceeding without gating its lines")
}

/// The tail a gate refusal carries when the refused line was read from a
/// script: the agent typed the runner, never the line the refusal quotes.
pub(super) fn origin_note(script: &str) -> String {
    format!(
        "\n\nThis line comes from the script `{script}`, which this command runs. The guard \
         reads every line a shell runner would execute, and it cannot tell a scratch repo \
         from a real one. A scratch bare repo can be seeded without a push: \
         `git -C <bare> fetch <src> <branch>:<branch>`. A syntax check (`bash -n`) is not gated."
    )
}

/// The piped runner's refusal, kept distinct from the file door's: it fires
/// only when the readable command text shows a push the pipe would carry
/// past the gate.
fn piped_refusal(command: &str) -> Refusal {
    Refusal(format!(
        "🚫 BLOCKED: a piped shell runner would carry a push past the gate\n\nCommand: {command}\n\n\
         The readable command text holds a push, and the script this command pipes into the \
         runner is not in the command text, so the protected-branch push gate can never read \
         the lines it executes. No marker opens this door: write the script to a file, feed it \
         with a quoted heredoc (`bash <<'EOF'`), or run the steps as typed commands."
    ))
}

#[cfg(test)]
#[path = "script_gate_tests.rs"]
mod tests;
