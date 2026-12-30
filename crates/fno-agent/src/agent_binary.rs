use std::path::{Path, PathBuf};

fn from_host(host: &Path) -> PathBuf {
    if host.file_name().is_some_and(|name| name == "fno-agent") {
        return host.to_path_buf();
    }
    if let Some(dir) = host.parent() {
        let sibling = dir.join("fno-agent");
        // A cargo test program lives in `deps`. It names a missing neighbour,
        // so a test starts neither its own tests again nor an installed fno.
        if sibling.is_file() || dir.file_name().is_some_and(|name| name == "deps") {
            return sibling;
        }
    }
    PathBuf::from("fno-agent")
}

/// The program that knows the `fno-agent` words. The daemon and other library
/// code run inside `fno`, which refuses those words, and on Linux a link to
/// `fno` reads as `fno`. So code that starts itself asks here and never starts
/// `current_exe()`.
pub(crate) fn resolve() -> PathBuf {
    std::env::current_exe().map_or_else(|_| PathBuf::from("fno-agent"), |host| from_host(&host))
}

#[cfg(test)]
#[path = "agent_binary_tests.rs"]
mod tests;
