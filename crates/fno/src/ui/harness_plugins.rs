//! Codex and OpenCode plugins for the app's Mods page, read through each
//! harness's own CLI. Nothing here edits a harness config file. Codex has no
//! on/off command, and `codex plugin remove` rewrites `config.toml` under
//! running codex workers, so its rows carry no control.

use super::plugins_feed::{command_output, ReadFailed};
use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness {
    Codex,
    Opencode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    /// Empty when the harness reports none.
    pub version: String,
    pub enabled: bool,
    /// What `plugin remove` takes, for a harness that offers uninstall here.
    pub remove: Option<String>,
}

impl Harness {
    pub const ALL: [Harness; 2] = [Harness::Codex, Harness::Opencode];

    pub fn program(self) -> &'static str {
        match self {
            Harness::Codex => "codex",
            Harness::Opencode => "opencode",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Harness::Codex => "Codex",
            Harness::Opencode => "OpenCode",
        }
    }

    fn list_args(self) -> &'static [&'static str] {
        match self {
            Harness::Codex => &["plugin", "list", "--json"],
            Harness::Opencode => &["plugin", "list"],
        }
    }

    /// The command line a failed read starts with.
    pub fn list_command(self) -> String {
        format!("{} {}", self.program(), self.list_args().join(" "))
    }

    /// A cold `codex plugin list` refreshes remote marketplaces and has been
    /// measured at over three minutes.
    fn read_secs(self) -> u64 {
        match self {
            Harness::Codex => 300,
            Harness::Opencode => 30,
        }
    }
}

pub fn installed(program: &str) -> bool {
    crate::product_boundary::find_on_path(program).is_some()
}

pub fn plugins(harness: Harness, project: &Path) -> Result<Vec<Plugin>, ReadFailed> {
    let bytes = command_output(
        Path::new(harness.program()),
        harness.list_args(),
        Some(project),
        Some(harness.read_secs()),
    )?;
    parse(harness, &bytes)
}

fn parse(harness: Harness, bytes: &[u8]) -> Result<Vec<Plugin>, ReadFailed> {
    let unreadable = || ReadFailed(format!("{} printed no listing", harness.list_command()));
    match harness {
        Harness::Codex => {
            let listing: CodexListing = serde_json::from_slice(bytes).map_err(|_| unreadable())?;
            Ok(listing
                .installed
                .into_iter()
                .map(|p| Plugin {
                    name: p.plugin_id,
                    version: p.version.unwrap_or_default(),
                    enabled: p.enabled,
                    remove: None,
                })
                .collect())
        }
        Harness::Opencode => opencode_table(&String::from_utf8_lossy(bytes)).ok_or_else(unreadable),
    }
}

#[derive(Deserialize)]
struct CodexListing {
    installed: Vec<CodexPlugin>,
}

#[derive(Deserialize)]
struct CodexPlugin {
    #[serde(rename = "pluginId")]
    plugin_id: String,
    version: Option<String>,
    enabled: bool,
}

/// `opencode plugin list` has no JSON form. It prints `ID VERSION SOURCE`
/// columns, or one line when empty. It lists only what OpenCode loads, so
/// every row is on.
fn opencode_table(text: &str) -> Option<Vec<Plugin>> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let head = lines.next()?;
    if head == "No plugins found" {
        return Some(Vec::new());
    }
    if !head.split_whitespace().eq(["ID", "VERSION", "SOURCE"]) {
        return None;
    }
    lines
        .map(|line| {
            let (id, rest) = line.split_once(char::is_whitespace)?;
            let (version, source) = rest.trim_start().split_once(char::is_whitespace)?;
            let source = source.trim_start();
            // A file in the plugins folder is not in the config, so
            // `plugin remove` cannot take it out.
            let local = version == "local" || source.starts_with('/') || source.starts_with('.');
            Some(Plugin {
                name: if id == "-" { source } else { id }.into(),
                version: if version == "-" { "" } else { version }.into(),
                enabled: true,
                remove: (!local && !source.starts_with('-')).then(|| source.into()),
            })
        })
        .collect()
}

pub fn remove_opencode(project: &Path, spec: &str) -> Result<(), ReadFailed> {
    command_output(
        Path::new("opencode"),
        &["plugin", "remove", spec],
        Some(project),
        Some(60),
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_harness_listing_parses_and_only_config_packages_can_be_removed() {
        let codex = parse(
            Harness::Codex,
            br#"{"installed":[{"pluginId":"pdf@shop","version":"1.0","enabled":false}],"available":[]}"#,
        )
        .unwrap();
        assert_eq!(
            codex,
            vec![Plugin {
                name: "pdf@shop".into(),
                version: "1.0".into(),
                enabled: false,
                remove: None,
            }]
        );

        let table = b"ID     VERSION  SOURCE\n-      -        @demo/tui\nnotes  local    /home/u/my plugins/notes.js\nweb    2.0.1    demo-web@latest\n";
        let rows = parse(Harness::Opencode, table).unwrap();
        let shown: Vec<_> = rows
            .iter()
            .map(|p| (p.name.as_str(), p.version.as_str(), p.remove.as_deref()))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("@demo/tui", "", Some("@demo/tui")),
                ("notes", "local", None),
                ("web", "2.0.1", Some("demo-web@latest")),
            ]
        );
        assert!(parse(Harness::Opencode, b"No plugins found\n")
            .unwrap()
            .is_empty());
        assert!(parse(Harness::Opencode, b"Error: boom").is_err());
    }
}
