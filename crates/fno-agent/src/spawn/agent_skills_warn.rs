//! A `claude --agent <name>` main thread loads the agent body but not the
//! frontmatter `skills:` list, and says nothing when it drops them. Spawn
//! reads the named agent file and warns, so the author moves the load into a
//! `Skill` call in the body.

use std::path::{Path, PathBuf};

use super::claude_ask::passthrough_value;

/// The warning line for a spawn whose `--agent` file lists skills, or `None`
/// when no agent is named, the file does not resolve, or it lists none.
pub fn warning(tail: &[String], cwd: &Path) -> Option<String> {
    let agent = passthrough_value(tail, "--agent", None)?;
    let text = agent_file(agent, cwd).and_then(|p| std::fs::read_to_string(p).ok())?;
    let skills = listed_skills(&text);
    if skills.is_empty() {
        return None;
    }
    Some(format!(
        "fno agent spawn: agent {agent} lists skills ({}) in its frontmatter, and `claude --agent` does not preload them on the main thread. Have the agent body call the Skill tool for each one.",
        skills.join(", ")
    ))
}

/// The agent file for a bare name: a project `.claude/agents` in `cwd` or an
/// ancestor, then the user's. A plugin-qualified name (`plugin:agent`) has no
/// local file and resolves to nothing.
fn agent_file(agent: &str, cwd: &Path) -> Option<PathBuf> {
    if agent.contains(['/', ':']) || agent.starts_with('.') {
        return None;
    }
    let file = format!("{agent}.md");
    let project = cwd
        .ancestors()
        .map(|d| d.join(".claude").join("agents").join(&file));
    let user =
        std::env::var_os("HOME").map(|h| Path::new(&h).join(".claude").join("agents").join(&file));
    project.chain(user).find(|p| p.is_file())
}

/// The `skills:` entries in a markdown file's frontmatter, as a YAML list or
/// a comma-separated string. A frontmatter that does not parse lists none.
fn listed_skills(text: &str) -> Vec<String> {
    let Some(rest) = text.strip_prefix("---\n") else {
        return Vec::new();
    };
    let Some(end) = rest.find("\n---") else {
        return Vec::new();
    };
    let Ok(fm) = serde_yaml_ng::from_str::<Frontmatter>(&rest[..end]) else {
        return Vec::new();
    };
    let items: Vec<&str> = match &fm.skills {
        Some(Skills::List(list)) => list.iter().map(String::as_str).collect(),
        Some(Skills::Csv(csv)) => csv.split(',').collect(),
        None => Vec::new(),
    };
    items
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

#[derive(serde::Deserialize)]
struct Frontmatter {
    skills: Option<Skills>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Skills {
    List(Vec<String>),
    Csv(String),
}

#[cfg(test)]
#[path = "agent_skills_warn_tests.rs"]
mod tests;
