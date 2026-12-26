//! Why codex runs no command on a Linux machine, and what a person can do.
//! codex's sandbox needs a user namespace, and Ubuntu keeps those from each
//! program that no AppArmor file names.

use crate::codex_profile::ASK_LIMIT;
use crate::sandbox_probe::run_bounded;
use std::path::Path;

/// Where the kernel says whether Ubuntu's rule is on.
const RULE: &str = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns";

/// The file that the doctor shows.
const FILE: &str = "/etc/apparmor.d/fno-codex";

/// Who reads the text. Each kind of start has its own option without a sandbox.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reader {
    Headless,
    Pane,
    Thread,
    Doctor,
}

/// The text for `reader` where codex runs no command at all. `None` where it
/// runs one, and where it gives no answer in time: slow is not broken.
pub(crate) fn note(cwd: &Path, reader: Reader) -> Option<String> {
    note_under(Path::new(RULE), cwd, reader)
}

fn note_under(rule: &Path, cwd: &Path, reader: Reader) -> Option<String> {
    if !crate::codex_hidden::mounts() {
        return None;
    }
    let said = failure(cwd)?;
    let is_on = std::fs::read_to_string(rule).is_ok_and(|on| on.trim() == "1");
    let is_refused = said.contains("not permitted") || said.contains("denied");
    let is_rule = is_on && is_refused;
    let why = if is_rule {
        "Ubuntu's rule against user namespaces stops its sandbox".to_string()
    } else {
        format!("codex says `{said}`")
    };
    let file = (is_rule && reader == Reader::Doctor)
        .then(|| apparmor_file(cwd))
        .flatten();
    let help = match (file, reader) {
        (Some(file), _) => format!(
            "The file below lifts the rule for codex alone. An administrator saves it as {FILE} \
             and loads it with `sudo apparmor_parser -r {FILE}`. If codex gets another path, \
             `fno doctor` shows a new file\n\n{file}"
        ),
        (None, Reader::Doctor) => "Without a sandbox a worker runs, and it can write wherever you \
             can: `--yolo` for a headless or pane worker, `--permission-mode \
             danger-full-access:never` for a thread"
            .to_string(),
        (None, Reader::Thread) => {
            without_sandbox(is_rule, "--permission-mode danger-full-access:never")
        }
        (None, Reader::Headless | Reader::Pane) => without_sandbox(is_rule, "--yolo"),
    };
    Some(format!(
        "codex runs no command on this machine: {why}. {help}"
    ))
}

fn without_sandbox(is_rule: bool, option: &str) -> String {
    let fix = if is_rule {
        "`fno doctor` shows the fix for codex alone. Or start"
    } else {
        "Start"
    };
    format!("{fix} a worker with `{option}`: it then has no sandbox and can write wherever you can")
}

/// Why the server holds a thread in `cwd` without its profile, for the refusal of
/// a turn. `None` where the profile works, so something else took it.
pub(crate) fn why_no_profile(cwd: &Path) -> Option<String> {
    if !crate::codex_hidden::mounts() || crate::codex_profile::runs_here(cwd) {
        return None;
    }
    let part = || "codex runs no command with fno's sandbox profile here".to_string();
    Some(note(cwd, Reader::Thread).unwrap_or_else(part))
}

/// Run `script` in codex's sandbox with the older setting `mode`.
fn in_sandbox(mode: &str, script: &str, cwd: &Path) -> (i32, String, String) {
    let mode = format!("sandbox_mode=\"{mode}\"");
    let codex = ["codex", "sandbox", "-c", mode.as_str(), "--"].map(String::from);
    run_bounded(&codex, &["/bin/sh", "-c", script], true, cwd, ASK_LIMIT)
}

/// The last line of codex's error where it does not run a command. A codex that
/// does not know the question ends with 2.
fn failure(cwd: &Path) -> Option<String> {
    let (code, out, err) = in_sandbox("workspace-write", "echo asked", cwd);
    if code <= 0 || code == 2 || out.lines().any(|line| line == "asked") {
        return None;
    }
    let mut lines = err.lines().rev().map(str::trim);
    lines.find(|line| !line.is_empty()).map(str::to_string)
}

/// An AppArmor file that lets only codex make user namespaces. It names two
/// programs: the one that starts the sandbox, which can be behind a script on
/// `PATH`, and the copy that codex's shared server runs.
fn apparmor_file(cwd: &Path) -> Option<String> {
    let ask = "readlink \"/proc/$PPID/exe\"";
    let (_, out, _) = in_sandbox("danger-full-access", ask, cwd);
    let program = out.lines().find(|line| line.starts_with('/'))?;
    let home = crate::paths::resolve_loose(&crate::codex_store::codex_home()?);
    let copies = home.join("packages/app-server-daemon/releases");
    let entry = |name: &str, path: &str| {
        format!("profile {name} \"{path}\" flags=(unconfined) {{\n  userns,\n}}\n")
    };
    let copy = format!("{}/*/bin/codex", escaped(&copies.to_string_lossy()));
    Some(format!(
        "abi <abi/4.0>,\ninclude <tunables/global>\n\n{}\n{}",
        entry("fno-codex", &escaped(program)),
        entry("fno-codex-server", &copy),
    ))
}

/// `path` as AppArmor reads it between quotes, where these stand for a pattern.
fn escaped(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if r#""\*?[]{}^"#.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
#[path = "codex_blocked_tests.rs"]
mod tests;
