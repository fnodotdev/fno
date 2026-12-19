//! fno never replaces `gh` (decision D3925): plain `gh` is the real GitHub
//! CLI, and fno's wrapper runs only when called by name, `fno-agent gh`.
//! Older installs wrote a two-line shim, `exec <fno-agent> gh "$@"`, over
//! the first `gh` on PATH or into the state root's `install/bin/github-cli`,
//! and it cost every plain gh call seconds. This module recognizes those
//! shims so install and update can remove them, putting back the `gh.pre-fno`
//! backup the installer made beside one.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const LEGACY_SHIM: &str = "#!/bin/sh\nexec fno-gh-proxy \"$@\"\n";

/// The state root's `install/bin/github-cli` dir, where older installs put the
/// shim: `$FNO_STATE_DIR` or `$HOME/.fno`, never a settings load.
pub fn proxy_dir() -> Option<PathBuf> {
    let root = std::env::var_os("FNO_STATE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".fno")))?;
    Some(crate::state_layout::place(&root, "bin").join("github-cli"))
}

/// `shlex.quote`: bare when every byte is shell-safe, else single-quoted.
pub fn shell_quote(word: &str) -> String {
    let safe = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c));
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\"'\"'"))
    }
}

/// The inverse of [`shell_quote`] for one word.
fn shell_unquote(word: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    c => out.push(c),
                }
            },
            c => out.push(c),
        }
    }
    Some(out)
}

pub fn wrapper(binary: &Path) -> String {
    format!(
        "#!/bin/sh\nexec {} gh \"$@\"\n",
        shell_quote(&binary.to_string_lossy())
    )
}

/// Any shim this installer wrote, current or from an older install.
pub fn is_wrapper(path: &Path) -> bool {
    if std::fs::read_to_string(path).ok().as_deref() == Some(LEGACY_SHIM) {
        return true;
    }
    wrapper_target(path).is_some()
}

/// The binary a wrapper shim execs, when the file reads as one of ours.
pub fn wrapper_target(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    if text == LEGACY_SHIM {
        return None;
    }
    let line = text
        .strip_prefix("#!/bin/sh\n")
        .and_then(|rest| rest.lines().next())?;
    let binary = line.strip_prefix("exec ")?.strip_suffix(" gh \"$@\"")?;
    shell_unquote(binary).map(PathBuf::from)
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

const PRE_FNO_GH: &str = "gh.pre-fno";

/// Every fno shim at `dir/gh` for each dir on `path` plus `extra`, PATH
/// order, each dir once.
pub fn shims_in(path: &str, extra: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    dirs.extend(extra.map(Path::to_path_buf));
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for dir in dirs {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let gh = dir.join("gh");
        if is_wrapper(&gh) {
            found.push(gh);
        }
    }
    found
}

/// Remove every fno gh shim on this process's PATH and in the state root,
/// one report line per shim. Called by install and update.
pub fn remove_shims() -> Vec<String> {
    remove_shims_in(
        &std::env::var("PATH").unwrap_or_default(),
        proxy_dir().as_deref(),
    )
}

/// [`remove_shims`] over a given PATH and state-root dir, so a test never
/// swaps the process-wide env. A `gh.pre-fno` beside a shim is the real gh
/// the installer displaced, so it moves back into place; otherwise the shim
/// is deleted and the next real gh on PATH answers.
pub(crate) fn remove_shims_in(path: &str, extra: Option<&Path>) -> Vec<String> {
    let mut lines = Vec::new();
    for shim in shims_in(path, extra) {
        let Some(dir) = shim.parent() else { continue };
        let backup = dir.join(PRE_FNO_GH);
        let restore = is_executable(&backup) && !is_wrapper(&backup);
        let outcome = if restore {
            std::fs::rename(&backup, &shim).map(|_| "restored the real gh from gh.pre-fno")
        } else {
            std::fs::remove_file(&shim).map(|_| "removed")
        };
        lines.push(match outcome {
            Ok(done) => format!("fno gh shim at {}: {done}", shim.display()),
            Err(e) => format!(
                "WARNING: fno gh shim at {} not removed ({e}); delete it by hand",
                shim.display()
            ),
        });
    }
    lines
}
