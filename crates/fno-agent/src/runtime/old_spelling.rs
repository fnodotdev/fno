//! An old command spelling: the one line that refuses it, and who is spared.
//!
//! Each command has one spelling. A typed old one runs nothing and names the
//! new one on stderr. A program that started before an update cannot change
//! what it calls, so its call still runs and prints nothing.

/// Set by the `fno` front door on its exec into `fno-agent`. An exec keeps
/// the shell as the parent, so the parent name cannot show the hand-over.
pub const FRONT_DOOR_ENV: &str = "FNO_FRONT_DOOR";

/// One old spelling and the one that replaced it, each as a full command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub old: String,
    pub new: String,
}

impl Moved {
    pub fn new(old: impl Into<String>, new: impl Into<String>) -> Self {
        Self {
            old: old.into(),
            new: new.into(),
        }
    }

    /// Two rewrites of one command line as one: what was typed, and where it
    /// ended.
    pub fn then(self, next: Moved) -> Moved {
        let old = match next.old.strip_prefix(&self.new) {
            Some(tail) => format!("{}{tail}", self.old),
            None => next.old,
        };
        Moved { old, new: next.new }
    }

    pub fn line(&self) -> String {
        format!(
            "{} is now {}. Nothing ran. If a script typed this, run fno update.",
            self.old, self.new
        )
    }

    /// Whether the caller must stop here: a typed old spelling prints the
    /// line, and a program's call goes on.
    #[must_use]
    pub fn refuse(&self) -> bool {
        let hook = std::env::var_os("FNO_HOOK_CONTEXT").is_some_and(|v| !v.is_empty());
        let typed = !spared(hook, parent_name().as_deref());
        if typed {
            eprintln!("{}", self.line());
        }
        typed
    }
}

/// Mark a child that outlives this process. Its parent can be gone before it
/// reads who called, and an orphan would read as typed.
pub fn hand_over(command: &mut std::process::Command) {
    command.env(FRONT_DOOR_ENV, "1");
}

/// True when a program called, not a person or an agent: a hook, an fno
/// process, the desktop app, or `fno` on another machine, which arrives over
/// ssh and execs in place, so its parent here is sshd.
fn spared(hook: bool, parent: Option<&str>) -> bool {
    hook || parent.is_some_and(|name| {
        matches!(name, "fno" | "fno-agent" | "fno-app" | "sshd") || name.starts_with("sshd-")
    })
}

fn parent_name() -> Option<String> {
    // SAFETY: getppid takes no argument and cannot fail.
    process_name(unsafe { libc::getppid() })
}

#[cfg(target_os = "macos")]
fn process_name(pid: libc::pid_t) -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: `name` is a caller-owned buffer; the kernel writes at most the
    // length passed with it.
    let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    let read = name.get(..usize::try_from(len).ok()?)?;
    (!read.is_empty()).then(|| String::from_utf8_lossy(read).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn process_name(pid: libc::pid_t) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(name.trim_end().to_string())
}

/// The `fno-agent` words a person has an `fno` command for. The other words
/// serve hooks, scripts and the daemon, and never refuse here.
pub const DIRECT: &[(&str, &str)] = &[
    ("adopt", "fno agent registry adopt"),
    ("announce", "fno mail announce"),
    ("ask", "fno mail ask"),
    ("attach", "fno agent session attach"),
    ("backlog", "fno backlog"),
    ("census", "fno agent fleet census"),
    ("claim", "fno agent claim"),
    ("digest", "fno agent fleet digest"),
    ("do", "fno do"),
    ("feed", "fno agent fleet feed"),
    ("list", "fno agent session list"),
    ("logs", "fno agent session logs"),
    ("loops", "fno agent loop control"),
    ("mail", "fno mail"),
    ("needs", "fno agent fleet needs"),
    ("pr", "fno do pr"),
    ("reap", "fno agent registry reap"),
    ("reconcile", "fno agent registry reconcile"),
    ("recover", "fno agent session recover"),
    ("rename", "fno agent registry rename"),
    ("restart", "fno restart"),
    ("resume", "fno agent session resume"),
    ("rm", "fno agent session rm"),
    ("spawn", "fno agent spawn"),
    ("status", "fno agent session status"),
    ("stop", "fno agent session stop"),
    ("trace", "fno agent fleet trace"),
    ("wait", "fno agent session wait"),
];

/// The hand-over marker, read once and taken out of the environment, so no
/// child of this process reads as handed over.
pub fn take_front_door() -> bool {
    let handed = std::env::var_os(FRONT_DOOR_ENV).is_some();
    std::env::remove_var(FRONT_DOOR_ENV);
    handed
}

/// The move a word typed straight at `fno-agent` owes. The test queue under
/// `claim queue` is a script door with no `fno` command.
pub fn direct(args: &[String]) -> Option<Moved> {
    let word = args.first()?;
    if word == "claim" && args.get(1).is_some_and(|leaf| leaf == "queue") {
        return None;
    }
    let (_, new) = DIRECT.iter().find(|(old, _)| old == word)?;
    Some(Moved::new(format!("fno-agent {word}"), *new))
}

#[cfg(test)]
#[path = "old_spelling_tests.rs"]
mod tests;
