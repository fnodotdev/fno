//! The line that tells a new user what to run next, read from the folder.
//! Every setup exit calls [`for_repo`]; the shape of the repo picks the line,
//! so the user is never sent to a command that refuses in their folder.

use crate::checks::repo_lint::git_capture;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The agent CLI a new user starts, and the sigil it spells an fno command with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StartAgent {
    pub program: &'static str,
    pub sigil: char,
}

pub(crate) const CLAUDE: StartAgent = StartAgent {
    program: "claude",
    sigil: '/',
};
pub(crate) const CODEX: StartAgent = StartAgent {
    program: "codex",
    sigil: '$',
};
const OPENCODE: StartAgent = StartAgent {
    program: "opencode",
    sigil: '/',
};

/// The agent to name: the user's `agents.defaults.provider` while it is wired,
/// else the first wired of Claude Code, Codex and OpenCode. Wired means on PATH
/// and carrying the fno plugin. File reads only; a read that fails counts as
/// not wired. A project's config wins over the user's, as for a bare spawn.
pub(crate) fn wired_agent() -> Option<StartAgent> {
    preferred(&wired_agents(), &stored_choice())
}

/// The wired ones of Claude Code, Codex and OpenCode, in that order.
pub(crate) fn wired_agents() -> Vec<StartAgent> {
    let Some(home) = crate::cli_hooks::env_path("HOME") else {
        return Vec::new();
    };
    [CLAUDE, CODEX, OPENCODE]
        .into_iter()
        .filter(|agent| {
            crate::setup_autowire::on_path(agent.program) && plugin_wired(*agent, &home)
        })
        .collect()
}

/// The stored `agents.defaults.provider`, empty when nobody chose.
pub(crate) fn stored_choice() -> String {
    let stored = crate::config_doctor::Settings::load().get("agents.defaults.provider");
    stored.as_str().unwrap_or_default().to_string()
}

/// The programs setup offers to start with: asked only when two or more are
/// wired and no choice is stored.
pub(crate) fn choices_to_ask(wired: &[StartAgent], stored: &str) -> Option<Vec<&'static str>> {
    (stored.is_empty() && wired.len() >= 2).then(|| wired.iter().map(|a| a.program).collect())
}

/// The stored choice when it names a wired agent, else the first wired one.
fn preferred(wired: &[StartAgent], stored: &str) -> Option<StartAgent> {
    wired
        .iter()
        .find(|agent| agent.program.eq_ignore_ascii_case(stored))
        .or_else(|| wired.first())
        .copied()
}

fn plugin_wired(agent: StartAgent, home: &Path) -> bool {
    if agent == CLAUDE {
        crate::setup_autowire::claude_tree(home).is_some()
    } else if agent == CODEX {
        codex_wired(&crate::must_enable::codex_home())
    } else {
        opencode_dir(home).join("plugins/footnote.js").is_file()
    }
}

fn codex_wired(codex_home: &Path) -> bool {
    #[derive(Deserialize)]
    struct Config {
        #[serde(default)]
        plugins: BTreeMap<String, Plugin>,
    }
    #[derive(Deserialize)]
    struct Plugin {
        enabled: Option<bool>,
    }
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| toml::from_str::<Config>(&text).ok())
        .is_some_and(|config| {
            config
                .plugins
                .iter()
                .any(|(id, plugin)| id.starts_with("fno@") && plugin.enabled != Some(false))
        })
}

fn opencode_dir(home: &Path) -> PathBuf {
    crate::cli_hooks::env_path("OPENCODE_CONFIG_DIR").unwrap_or_else(|| {
        crate::cli_hooks::env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("opencode")
    })
}

/// What to type once the folder is ready: start `agent` here and give target
/// one task. With no wired agent, the command alone.
fn target_step(agent: Option<StartAgent>) -> String {
    match agent {
        Some(StartAgent { program, sigil }) => format!(
            "run {program} here (sign in if it asks), then type {sigil}fno:target with one small task"
        ),
        None => "/fno:target \"<your first feature>\"".to_string(),
    }
}

/// The next step for the repo at `root`. Shapes are tested in order; the
/// first match wins. `ci_declared_none` is the `ci.declared_none` setting.
pub(crate) fn first_step(root: &Path, ci_declared_none: bool, agent: Option<StartAgent>) -> String {
    let target = target_step(agent);
    if !root.join(".git").exists() {
        let sigil = agent.map_or('/', |a| a.sigil);
        return format!(
            "git init, then gh repo create --source . --private --push, then {target}. \
             With only an idea and no code yet, start with {sigil}fno:talk \"<your idea>\"."
        );
    }
    let origin = git_capture(root, &["remote", "get-url", "origin"]).unwrap_or_default();
    if !origin.contains("github.com") {
        return format!(
            "gh repo create --source . --private --push (target opens a PR, so it needs a \
             GitHub remote), then {target}"
        );
    }
    if !ci_declared_none && !has_workflow(root) {
        return format!(
            "add a GitHub Actions workflow under .github/workflows, or run \
             fno config set ci.declared_none true if this repo has no CI; then {target}"
        );
    }
    target
}

/// The first-step line for the current repo and settings.
pub(crate) fn for_repo() -> String {
    let root = super::setup_run::repo_root();
    let ci_declared_none =
        crate::config_doctor::Settings::load().get("ci.declared_none") == Value::Bool(true);
    first_step(&root, ci_declared_none, wired_agent())
}

/// A next step for a terminal: the command starts its own line, so the wrap
/// of a long line never cuts it.
pub(crate) fn for_terminal(line: &str) -> String {
    line.replace(", then type ", ", then type\n  ")
}

fn has_workflow(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root.join(".github/workflows")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.ends_with(".yml") || name.ends_with(".yaml")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn first_step_reads_the_folder_shape() {
        let empty = tempfile::tempdir().unwrap();
        let line = first_step(empty.path(), false, Some(CODEX));
        assert!(line.starts_with("git init"));
        assert!(line.contains("run codex here (sign in if it asks), then type $fno:target"));
        assert!(line.contains("$fno:talk"));

        let no_remote = tempfile::tempdir().unwrap();
        git(no_remote.path(), &["init", "-q"]);
        assert!(first_step(no_remote.path(), false, None)
            .starts_with("gh repo create --source . --private --push"));

        let gh = tempfile::tempdir().unwrap();
        git(gh.path(), &["init", "-q"]);
        git(
            gh.path(),
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        assert!(first_step(gh.path(), false, None).contains("fno config set ci.declared_none true"));
        let ready =
            "run claude here (sign in if it asks), then type /fno:target with one small task";
        assert_eq!(first_step(gh.path(), true, Some(CLAUDE)), ready);

        std::fs::create_dir_all(gh.path().join(".github/workflows")).unwrap();
        std::fs::write(gh.path().join(".github/workflows/ci.yml"), "name: ci\n").unwrap();
        assert_eq!(first_step(gh.path(), false, Some(CLAUDE)), ready);

        // A `.git` that git cannot read: the probe returns None, which is the no-remote line.
        let broken = tempfile::tempdir().unwrap();
        std::fs::write(broken.path().join(".git"), "not a repo\n").unwrap();
        assert!(first_step(broken.path(), false, None).starts_with("gh repo create"));

        // Which agent the line names: the stored choice, else today's order.
        let two = [CLAUDE, CODEX];
        assert_eq!(preferred(&two, "Codex"), Some(CODEX));
        assert_eq!(preferred(&two, "opencode"), Some(CLAUDE));
        assert_eq!(preferred(&two, ""), Some(CLAUDE));
        assert_eq!(preferred(&[CODEX], "claude"), Some(CODEX));
        assert_eq!(preferred(&[], "codex"), None);
        // Setup asks only a two-agent user who has not chosen.
        assert_eq!(choices_to_ask(&two, ""), Some(vec!["claude", "codex"]));
        assert_eq!(choices_to_ask(&two, "codex"), None);
        assert_eq!(choices_to_ask(&[CLAUDE], ""), None);
    }
}
