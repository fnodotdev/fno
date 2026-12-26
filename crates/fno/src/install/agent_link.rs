//! `fno-agent` as an install holds it: a link to the `fno` beside it, which
//! acts as the agent program when it is started by that name.
//!
//! A release before the link shipped two programs, so every door here also
//! takes a real `fno-agent` file. The one state to avoid is the link beside an
//! `fno` that does not know the name: `fno` lands before the link does, and a
//! real `fno-agent` lands before the older `fno` that needs it.

use std::io;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;

use crate::process_admission::{output_bounded, std_command, LOCAL_SECS};

pub(crate) const AGENT: &str = "fno-agent";
const FRONT: &str = "fno";

/// Whether `dir` holds `fno-agent` as the link to its own `fno`.
pub(crate) fn is_link(dir: &Path) -> bool {
    std::fs::read_link(dir.join(AGENT)).is_ok_and(|to| to == Path::new(FRONT))
}

/// Put `name` out of `from` at `tmp`, ready for a rename: the link as a link,
/// any other file as a program. The old `tmp` goes first, because a copy onto a
/// link writes through it.
pub(crate) fn stage(from: &Path, name: &str, tmp: &Path) -> io::Result<()> {
    let _ = std::fs::remove_file(tmp);
    if name == AGENT && is_link(from) {
        return symlink(FRONT, tmp);
    }
    std::fs::copy(from.join(name), tmp)?;
    std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o755))
}

/// Whether `fno-agent` in `dest` has to change its kind to match `from`. None
/// when both hold the same kind, so the bytes decide.
pub(crate) fn kind_differs(from: &Path, dest: &Path) -> Option<bool> {
    if is_link(from) {
        // A link to another folder is PATH wiring, and stays.
        return Some(
            std::fs::symlink_metadata(dest.join(AGENT)).map_or(true, |held| held.is_file()),
        );
    }
    is_link(dest).then_some(true)
}

/// Make `fno-agent` in `dir` the link, by one rename over whatever has the name.
pub(crate) fn place(dir: &Path) -> io::Result<()> {
    let tmp = dir.join(format!(".{AGENT}.link-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let placed = symlink(FRONT, &tmp).and_then(|_| std::fs::rename(&tmp, dir.join(AGENT)));
    if placed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    placed
}

/// Sort `names` into the order they may land in when `from` is their source.
pub(crate) fn sort_for_landing(names: &mut [String], from: &Path) {
    if is_link(from) {
        names.sort_by_key(|name| name == AGENT);
    } else {
        names.sort_by_key(|name| name != AGENT);
    }
}

/// Turn a second full program into the link when both files are one build. An
/// updater from before the link copies through it and leaves two full copies.
/// The bytes cannot decide: a local signature differs between the two names.
/// So each file answers under the name `fno-agent`, and an `fno` that does not
/// know the name answers otherwise.
pub(crate) fn join_same_build(dir: &Path) -> io::Result<bool> {
    let real = |name| std::fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file());
    if !real(AGENT) || !real(FRONT) {
        return Ok(false);
    }
    let Some(build) = clean_build(&dir.join(FRONT)) else {
        return Ok(false);
    };
    if clean_build(&dir.join(AGENT)).as_ref() != Some(&build) {
        return Ok(false);
    }
    place(dir).map(|_| true)
}

/// The same for the folder this process runs from. `fno-agent pr-watch refresh`
/// is the first step an older updater runs from the files it placed.
pub fn join_own_build() {
    let own = std::env::current_exe().and_then(|exe| exe.canonicalize());
    let Some(dir) = own.as_deref().ok().and_then(Path::parent) else {
        return;
    };
    match join_same_build(dir) {
        Ok(true) => println!("fno update: fno-agent in {} is now a link", dir.display()),
        Ok(false) => {}
        Err(e) => eprintln!("fno update: WARNING: fno-agent stays a second copy: {e}"),
    }
}

/// What `<program> version --json` tells about its build.
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
struct AgentBuild {
    package: String,
    crates_rev: String,
    dirty: bool,
    profile: String,
    /// Only the agent program prints it.
    build: String,
}

/// The build `program` reports under the name `fno-agent`. None when it does
/// not answer as the agent, or when its build has no commit to compare by.
fn clean_build(program: &Path) -> Option<AgentBuild> {
    let mut probe = std_command(program);
    probe.arg0(AGENT).args(["version", "--json"]);
    let out = output_bounded(&mut probe, LOCAL_SECS).ok()?;
    let build: AgentBuild = serde_json::from_slice(&out.stdout).ok()?;
    (!build.dirty && build.crates_rev != "unknown").then_some(build)
}

#[cfg(test)]
#[path = "agent_link_tests.rs"]
mod tests;
