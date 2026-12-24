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
    pub claude_name: String,
}

impl Connector {
    pub fn new(name: String, source: String) -> Self {
        Self {
            claude_name: name.clone(),
            name,
            source,
        }
    }

    pub fn plugin(name: String, plugin_id: &str) -> Self {
        let plugin = plugin_id.split('@').next().unwrap_or(plugin_id);
        Self {
            claude_name: format!("plugin:{plugin}:{name}"),
            name,
            source: plugin_id.into(),
        }
    }

    pub fn key(&self) -> (String, String) {
        (self.source.clone(), self.name.clone())
    }
}

#[derive(Default)]
pub struct ConnectorRead {
    pub rows: Vec<Connector>,
    pub errors: Vec<ReadFailed>,
    pub refreshed: Vec<String>,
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
        .map(|name| Connector::new(name, source.into()))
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

#[derive(Deserialize)]
struct UserServers {
    #[serde(rename = "mcpServers", default)]
    names: BTreeMap<String, IgnoredAny>,
    #[serde(default)]
    projects: BTreeMap<String, Servers>,
}

pub fn user_connector_names(bytes: &[u8], project: &Path) -> Result<Vec<Connector>, ReadFailed> {
    let mut parsed: UserServers = serde_json::from_slice(bytes)
        .map_err(|_| ReadFailed("user: connector settings are not valid JSON".into()))?;
    let mut rows: Vec<_> = parsed
        .names
        .into_keys()
        .map(|name| Connector::new(name, "user".into()))
        .collect();
    if let Some(local) = parsed.projects.remove(project.to_string_lossy().as_ref()) {
        rows.extend(
            local
                .names
                .into_keys()
                .map(|name| Connector::new(name, "local".into())),
        );
    }
    Ok(rows)
}

pub fn connectors(project: &Path) -> ConnectorRead {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    connectors_in(project, home.as_deref())
}

fn connectors_in(project: &Path, home: Option<&Path>) -> ConnectorRead {
    let mut read = ConnectorRead::default();
    let files = home
        .map(|h| (h.join(".claude.json"), "user"))
        .into_iter()
        .chain(std::iter::once((project.join(".mcp.json"), "project")));
    for (path, source) in files {
        let parsed = match std::fs::read(path) {
            Ok(bytes) if source == "user" => user_connector_names(&bytes, project),
            Ok(bytes) => connector_names(&bytes, source),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(ReadFailed(format!(
                "{source}: connector settings could not be read"
            ))),
        };
        match parsed {
            Ok(rows) => {
                read.refreshed.push(source.into());
                if source == "user" {
                    read.refreshed.push("local".into());
                }
                read.rows.extend(rows);
            }
            Err(e) => read.errors.push(e),
        }
    }
    read
}

pub fn connector_status(output: &str, claude_name: &str) -> &'static str {
    let Some(line) = output
        .lines()
        .find(|line| line.trim_start().starts_with(&format!("{claude_name}:")))
    else {
        return "Not returned by Claude";
    };
    let Some((_, status)) = line.rsplit_once(" - ") else {
        return "Unknown connector status";
    };
    let status = status.trim().to_ascii_lowercase();
    if status.contains("pending approval") {
        "Pending approval"
    } else if status.contains("not checked") {
        "Not checked"
    } else if status.contains("needs authentication")
        || status.contains("needs sign-in")
        || status.contains("login required")
    {
        "Needs sign-in"
    } else if status.contains("connected") && !status.contains("disconnected") {
        "Signed in"
    } else {
        "Connection failed"
    }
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

pub fn skill_count(plugin: &Plugin) -> Option<usize> {
    let entries = std::fs::read_dir(Path::new(&plugin.install_path).join("skills")).ok()?;
    let mut count = 0;
    for entry in entries {
        let entry = entry.ok()?;
        if entry.path().join("SKILL.md").is_file() {
            count += 1;
        }
    }
    Some(count)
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
            vec![Connector::new("calendar".into(), "project".into())]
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
        let row = rows.first().unwrap();
        assert!(!row.enabled);
        assert_eq!(row.scope, "project");
        assert_eq!(row.mcp_servers.keys().collect::<Vec<_>>(), vec!["calendar"]);
    }

    #[test]
    fn ext_claude_option_ids_are_refused() {
        assert!(valid_id("--help").is_err());
        assert!(valid_id("desk@market").is_ok());
    }
}

#[cfg(test)]
mod connector_tests {
    use super::*;

    #[test]
    fn connector_status_uses_status_not_url_or_short_plugin_name() {
        for (status, expected) in [
            ("✓ Connected", "Signed in"),
            ("✗ Failed to connect", "Connection failed"),
            ("⚠ Needs authentication", "Needs sign-in"),
            ("Pending approval", "Pending approval"),
            ("Not checked", "Not checked"),
        ] {
            let output = format!("plugin:desk:calendar: https://auth.example.com - {status}");
            assert_eq!(connector_status(&output, "plugin:desk:calendar"), expected);
            assert_eq!(
                connector_status(&output, "calendar"),
                "Not returned by Claude"
            );
        }
        let connector = Connector::plugin("calendar".into(), "desk@market");
        assert_eq!(connector.claude_name, "plugin:desk:calendar");
        assert_ne!(
            connector.key(),
            Connector::new("calendar".into(), "project".into()).key()
        );
    }

    #[test]
    fn local_connector_names_follow_only_the_focused_project() {
        let rows = user_connector_names(br#"{"mcpServers":{"global":{"env":{"TOKEN":"secret"}}},"projects":{"/work":{"mcpServers":{"local-server":{"headers":{"Authorization":"secret"}}}},"/other":{"mcpServers":{"hidden":{"url":"secret"}}}}}"#, Path::new("/work")).unwrap();
        assert_eq!(
            rows,
            vec![
                Connector::new("global".into(), "user".into()),
                Connector::new("local-server".into(), "local".into())
            ]
        );
        assert!(!format!("{rows:?}").contains("secret"));
    }
}

#[cfg(test)]
mod partial_read_tests {
    use super::*;

    #[test]
    fn malformed_project_settings_keep_user_connector_names() {
        let root = std::env::temp_dir().join(format!("claude-connectors-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".claude.json"),
            br#"{"mcpServers":{"calendar":{"url":"secret"}}}"#,
        )
        .unwrap();
        std::fs::write(root.join(".mcp.json"), "secret invalid JSON").unwrap();
        let read = connectors_in(&root, Some(&root));
        assert_eq!(
            read.rows,
            vec![Connector::new("calendar".into(), "user".into())]
        );
        assert_eq!(
            read.errors,
            vec![ReadFailed(
                "project: connector settings are not valid JSON".into()
            )]
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
