//! The lean start for a `codex exec` worker: the fno plugin and the project's
//! files, none of the user's other plugins or memories. `--ignore-user-config`
//! is not used: it also drops the fno plugin. MCP servers are left alone: a
//! `-c mcp_servers.<name>.enabled=false` override fails config load with
//! "invalid transport" on codex 0.166.0.

/// `-c` pairs that switch off every plugin the user's codex config names
/// except the fno plugin, and the memories feature. A key the
/// passthrough already sets keeps the operator's value.
pub(crate) fn blank_slate_tokens(user_config: &str, passthrough: &[String]) -> Vec<String> {
    let set_by_operator = |key: &str| {
        passthrough
            .windows(2)
            .any(|w| matches!(w, [flag, value] if matches!(flag.as_str(), "-c" | "--config") && value.starts_with(key)))
    };
    let doc: toml::Table = user_config.parse().unwrap_or_default();
    let names = |table: &str| -> Vec<String> {
        doc.get(table)
            .and_then(toml::Value::as_table)
            .map(|t| t.keys().cloned().collect())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for id in names("plugins")
        .into_iter()
        .filter(|id| !id.starts_with("fno@"))
    {
        let key = format!("plugins.\"{id}\".enabled");
        if !set_by_operator(&key) {
            out.extend(["-c".to_string(), format!("{key}=false")]);
        }
    }
    if !set_by_operator("features.memories") {
        out.extend(["-c".to_string(), "features.memories=false".to_string()]);
    }
    out
}

/// The `-c features.apps=false` pair for a codex worker on a local route:
/// ChatGPT apps put a 273K first prompt in front of a 262K window. A
/// passthrough that already sets the key keeps the operator's value.
pub(crate) fn local_route_tokens(
    route: Option<&crate::codex_route::CodexRoute>,
    passthrough: &[String],
) -> Vec<String> {
    let set_by_operator = passthrough.windows(2).any(|w| {
        matches!(w, [flag, value] if matches!(flag.as_str(), "-c" | "--config") && value.starts_with("features.apps"))
    });
    if route.is_some_and(|r| r.local) && !set_by_operator {
        vec!["-c".to_string(), "features.apps=false".to_string()]
    } else {
        Vec::new()
    }
}

/// [`blank_slate_tokens`] over the user's `$CODEX_HOME/config.toml`; a missing
/// file reads as no plugins, so only the memories pair remains.
pub(crate) fn blank_slate_for_user(passthrough: &[String]) -> Vec<String> {
    let text = crate::codex_store::codex_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.toml")).ok())
        .unwrap_or_default();
    blank_slate_tokens(&text, passthrough)
}

#[cfg(test)]
#[path = "codex_blank_slate_tests.rs"]
mod tests;
