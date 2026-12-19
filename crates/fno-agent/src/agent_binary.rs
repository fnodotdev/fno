use std::path::{Path, PathBuf};

fn from_host(host: &Path) -> PathBuf {
    if host.file_name().is_some_and(|name| name == "fno-agent") {
        return host.to_path_buf();
    }
    if let Some(sibling) = host.parent().map(|dir| dir.join("fno-agent")) {
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from("fno-agent")
}

pub(crate) fn resolve() -> PathBuf {
    if let Some(path) = std::env::var_os("FNO_AGENTS_BIN")
        .filter(|path| !path.is_empty())
        .or_else(|| std::env::var_os("FNO_AGENT_BIN").filter(|path| !path.is_empty()))
    {
        return path.into();
    }
    std::env::current_exe().map_or_else(|_| PathBuf::from("fno-agent"), |host| from_host(&host))
}

#[cfg(test)]
#[path = "agent_binary_tests.rs"]
mod tests;
