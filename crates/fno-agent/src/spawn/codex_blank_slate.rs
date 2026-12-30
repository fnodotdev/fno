//! The lean start for a `codex exec` worker: the fno plugin and the project's
//! files, none of the user's other plugins or memories. `--ignore-user-config`
//! is not used: it also drops the fno plugin. MCP servers are left alone: a
//! `-c mcp_servers.<name>.enabled=false` override fails config load with
//! "invalid transport" on codex 0.166.0.

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct UserCodexConfig {
    plugins: toml::Table,
}

/// The plugin ids the user's codex config names, less one fno plugin. Two fno
/// entries (`fno@fno` and `fno@footnote`) list the same skills twice, so
/// `fno@fno` is kept when present, else the first `fno@*`.
fn plugins_to_disable(user_config: &str) -> Vec<String> {
    let plugins = toml::from_str::<UserCodexConfig>(user_config)
        .unwrap_or_default()
        .plugins;
    let ids: Vec<String> = plugins.keys().cloned().collect();
    let kept = ids
        .iter()
        .find(|id| id.as_str() == "fno@fno")
        .or_else(|| ids.iter().find(|id| id.starts_with("fno@")))
        .cloned();
    ids.into_iter()
        .filter(|id| Some(id) != kept.as_ref())
        .collect()
}

/// One `-c plugins={"<id>"={enabled=false},...}` pair switching those plugins
/// off. The inline-table form is required: codex ignores the dotted
/// `plugins."<id>".enabled=false` spelling, so the plugin's hooks and skills
/// still load. A passthrough that sets `plugins` keeps the operator's value.
pub(crate) fn plugin_off_tokens(user_config: &str, passthrough: &[String]) -> Vec<String> {
    let ids = plugins_to_disable(user_config);
    if ids.is_empty() || set_by_operator(passthrough, "plugins") {
        return Vec::new();
    }
    let entries: Vec<String> = ids
        .iter()
        .map(|id| format!("\"{id}\"={{enabled=false}}"))
        .collect();
    vec![
        "-c".to_string(),
        format!("plugins={{{}}}", entries.join(",")),
    ]
}

fn set_by_operator(passthrough: &[String], key: &str) -> bool {
    passthrough.windows(2).any(|w| {
        matches!(w, [flag, value] if matches!(flag.as_str(), "-c" | "--config") && value.starts_with(key))
    })
}

/// [`plugin_off_tokens`] plus the memories feature off.
pub(crate) fn blank_slate_tokens(user_config: &str, passthrough: &[String]) -> Vec<String> {
    let mut out = plugin_off_tokens(user_config, passthrough);
    if !set_by_operator(passthrough, "features.memories") {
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

fn user_config_text() -> String {
    crate::codex_store::codex_home()
        .and_then(|home| std::fs::read_to_string(home.join("config.toml")).ok())
        .unwrap_or_default()
}

/// [`blank_slate_tokens`] over the user's `$CODEX_HOME/config.toml`; a missing
/// file reads as no plugins, so only the memories pair remains.
pub(crate) fn blank_slate_for_user(passthrough: &[String]) -> Vec<String> {
    blank_slate_tokens(&user_config_text(), passthrough)
}

/// [`plugin_off_tokens`] over the user's `$CODEX_HOME/config.toml`, for the
/// launch paths that add the memories pair through `lean_worker_flags` and for
/// a pane, which sends none.
pub(crate) fn plugin_off_for_user() -> Vec<String> {
    plugin_off_tokens(&user_config_text(), &[])
}

/// The `plugins` value a thread config map carries: the same switches
/// [`plugin_off_for_user`] passes as a `-c` pair, as a JSON object.
pub(crate) fn plugin_off_object_for_user() -> Option<serde_json::Value> {
    let ids = plugins_to_disable(&user_config_text());
    (!ids.is_empty()).then(|| {
        serde_json::Value::Object(
            ids.into_iter()
                .map(|id| (id, serde_json::json!({"enabled": false})))
                .collect(),
        )
    })
}

#[cfg(test)]
#[path = "codex_blank_slate_tests.rs"]
mod tests;
