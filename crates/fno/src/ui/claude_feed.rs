use super::plugins_feed::{command_output, ReadFailed};
use serde::{de::IgnoredAny, Deserialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Deserialize)]
pub struct Plugin {
    pub id: String,
    pub version: String,
    pub scope: String,
    pub enabled: bool,
    #[serde(rename = "installPath")]
    pub install_path: String,
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: BTreeMap<String, IgnoredAny>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connector {
    pub name: String,
    pub source: String,
}

#[derive(Deserialize)]
struct Servers {
    #[serde(rename = "mcpServers", default)]
    names: BTreeMap<String, IgnoredAny>,
}

pub fn connector_names(bytes: &[u8], source: &str) -> Result<Vec<Connector>, ReadFailed> {
    let parsed: Servers = serde_json::from_slice(bytes)
        .map_err(|_| ReadFailed(format!("{source}: connector settings are not valid JSON")))?;
    Ok(parsed
        .names
        .into_keys()
        .map(|name| Connector {
            name,
            source: source.into(),
        })
        .collect())
}

pub fn parse_plugins(bytes: &[u8]) -> Result<Vec<Plugin>, ReadFailed> {
    serde_json::from_slice(bytes)
        .map_err(|_| ReadFailed("claude plugin list --json printed no listing".into()))
}

pub fn plugins(project: &Path) -> Result<Vec<Plugin>, ReadFailed> {
    parse_plugins(&command_output(
        Path::new("claude"),
        &["plugin", "list", "--json"],
        Some(project),
        Some(15),
    )?)
}

pub fn connectors(project: &Path) -> Result<Vec<Connector>, ReadFailed> {
    let mut rows = Vec::new();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let files = home
        .map(|h| (h.join(".claude.json"), "user"))
        .into_iter()
        .chain(std::iter::once((project.join(".mcp.json"), "project")));
    for (path, source) in files {
        match std::fs::read(path) {
            Ok(bytes) => rows.extend(connector_names(&bytes, source)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(ReadFailed(format!(
                    "{source}: connector settings could not be read"
                )))
            }
        }
    }
    Ok(rows)
}

pub fn valid_id(id: &str) -> Result<(), ReadFailed> {
    if id.is_empty() || id.starts_with('-') || id.chars().any(char::is_control) {
        Err(ReadFailed("Invalid Claude plugin or connector name".into()))
    } else {
        Ok(())
    }
}

pub fn switch(project: &Path, id: &str, on: bool) -> Result<(), ReadFailed> {
    valid_id(id)?;
    command_output(
        Path::new("claude"),
        &["plugin", if on { "enable" } else { "disable" }, id],
        Some(project),
        Some(15),
    )
    .map(|_| ())
}

pub fn skill_count(plugin: &Plugin) -> usize {
    std::fs::read_dir(Path::new(&plugin.install_path).join("skills"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.path().join("SKILL.md").is_file())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_claude_connector_values_never_leave_parser() {
        let rows = connector_names(
            br#"{"mcpServers":{"calendar":{"env":{"TOKEN":"secret"},"url":"https://secret"}}}"#,
            "project",
        )
        .unwrap();
        assert_eq!(
            rows,
            vec![Connector {
                name: "calendar".into(),
                source: "project".into()
            }]
        );
        assert!(!format!("{rows:?}").contains("secret"));
    }

    #[test]
    fn ext_claude_bad_json_reports_no_input_values() {
        let error = connector_names(b"secret invalid json", "project").unwrap_err();
        assert!(!error.0.contains("secret"));
    }

    #[test]
    fn ext_claude_plugins_keep_scope_and_switch() {
        let rows = parse_plugins(br#"[{"id":"desk@market","version":"1","scope":"project","enabled":false,"installPath":"/tmp/desk","mcpServers":{"calendar":{"token":"secret"}}}]"#).unwrap();
        assert!(!rows[0].enabled);
        assert_eq!(rows[0].scope, "project");
        assert_eq!(
            rows[0].mcp_servers.keys().collect::<Vec<_>>(),
            vec!["calendar"]
        );
    }

    #[test]
    fn ext_claude_option_ids_are_refused() {
        assert!(valid_id("--help").is_err());
        assert!(valid_id("desk@market").is_ok());
    }
}
