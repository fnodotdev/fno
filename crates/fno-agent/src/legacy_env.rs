//! The one-release env fallback for the `fno-agents` -> `fno-agent` rename.
//! Every binary calls [`adopt`] first in `main`, before it starts a thread:
//! each `FNO_AGENTS_<X>` the caller set becomes `FNO_AGENT_<X>` unless the new
//! name is already set. Every later read, and every child process, then sees
//! the new name. A worker spawned before the upgrade keeps its old env and
//! still resolves the same home and binaries.

const OLD: &str = "FNO_AGENTS_";
const NEW: &str = "FNO_AGENT_";

/// The (new name, value) pairs to set: one per old-prefixed var whose new
/// name is absent from `vars`.
pub fn renames(vars: &[(String, String)]) -> Vec<(String, String)> {
    vars.iter()
        .filter_map(|(key, value)| {
            let new = format!("{NEW}{}", key.strip_prefix(OLD)?);
            (!vars.iter().any(|(k, _)| *k == new)).then(|| (new, value.clone()))
        })
        .collect()
}

/// Copy each old-prefixed var to its new name in this process's env. A var
/// that is not UTF-8 is skipped: `std::env::vars` would panic on it.
pub fn adopt() {
    let vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    for (key, value) in renames(&vars) {
        std::env::set_var(key, value);
    }
}

#[cfg(test)]
#[path = "legacy_env_tests.rs"]
mod tests;
