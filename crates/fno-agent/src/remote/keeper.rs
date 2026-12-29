//! The launchd agents that keep a remote listener up across reboots: the
//! door (`fno-agent remote serve --install`) and the gateway
//! (`fno config remote enable`). In the shape of the web-bridge keeper
//! (crates/fno/src/serve/web_agent.rs): bootout, bootstrap with retry,
//! launchd fires RunAtLoad. The plist file name is fixed; the Label carries
//! this HOME's suffix like every other fno agent.
//!
//! `tailscale serve --bg` keeps its own config across reboots (Tailscale's
//! serve docs, "Effects of rebooting and restarting"), so the door prints
//! that one line for the user and never re-asserts it. The gateway's route
//! belongs to `fno config remote enable`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths::AgentsHome;

/// One listener launchd keeps up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    /// The plist's file stem and the label before this HOME's suffix.
    stem: &'static str,
    /// What the binary that installs this agent runs.
    argv: Vec<String>,
    log: &'static str,
    /// The command that stops it for real; the plist carries it as a comment.
    undo: &'static str,
}

/// The door: `<fno-agent> remote serve --port <port>`.
pub fn door(port: u16) -> Agent {
    Agent {
        stem: "sh.fno.remote-door",
        argv: ["remote", "serve", "--port", &port.to_string()]
            .map(String::from)
            .to_vec(),
        log: "door.log",
        undo: "fno-agent remote serve --uninstall",
    }
}

/// The gateway: `<fno> mux serve --gateway --port <port>`.
pub fn gateway(port: u16) -> Agent {
    Agent {
        stem: "sh.fno.remote-gateway",
        argv: ["mux", "serve", "--gateway", "--port", &port.to_string()]
            .map(String::from)
            .to_vec(),
        log: "gateway.log",
        undo: "fno config remote enable --off",
    }
}

impl Agent {
    pub fn label(&self) -> String {
        format!("{}.{}", self.stem, crate::launchd_labels::launchd_suffix())
    }

    fn plist(&self) -> PathBuf {
        launch_agents_dir().join(format!("{}.plist", self.stem))
    }

    /// The `ProgramArguments` array: what decides whether an installed agent
    /// is this one.
    fn program(&self, exe: &Path) -> String {
        let words: String = std::iter::once(exe.display().to_string())
            .chain(self.argv.iter().cloned())
            .map(|w| format!("    <string>{}</string>\n", xml_escape(&w)))
            .collect();
        format!("<key>ProgramArguments</key>\n  <array>\n{words}  </array>")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KeeperError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("launchctl bootstrap {domain} {} failed (rc={rc})", plist.display())]
    Bootstrap {
        domain: String,
        plist: PathBuf,
        rc: i32,
    },
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> KeeperError + '_ {
    move |source| KeeperError::Io {
        path: path.to_path_buf(),
        source,
    }
}
const LAUNCHCTL_TIMEOUT_S: u64 = 10;

fn launch_agents_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library")
        .join("LaunchAgents")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The plist that runs `<exe>` with the agent's argv.
pub fn render_plist(agent: &Agent, exe: &Path, home: &AgentsHome) -> String {
    let log = home.remote_dir().join(agent.log);
    let path = std::env::var("PATH").unwrap_or_default();
    let user_home = std::env::var("HOME").unwrap_or_default();
    let agents_home = home.root().display().to_string();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Keeps an fno remote listener up across reboots. Stop it for real with
     `{undo}`. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  {program}
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>{path}</string>
    <key>HOME</key>
    <string>{user_home}</string>
    <key>FNO_AGENT_HOME</key>
    <string>{agents_home}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        undo = agent.undo,
        label = xml_escape(&agent.label()),
        program = agent.program(exe),
        path = xml_escape(&path),
        user_home = xml_escape(&user_home),
        agents_home = xml_escape(&agents_home),
        log = xml_escape(&log.display().to_string()),
    )
}

/// launchctl under a hard bound; the exit code, or -1 on a hang or a
/// missing binary.
fn launchctl(args: &[&str]) -> i32 {
    let mut cmd = Command::new("launchctl");
    cmd.args(args);
    // Status only: a cut after the exit keeps the code, so a bootstrap that
    // exited 0 is never retried.
    match fno_proto::capture::status_of(crate::bounded_cmd::output_with_timeout_result(
        cmd,
        LAUNCHCTL_TIMEOUT_S,
    )) {
        Ok(status) => status.code().unwrap_or(-1),
        Err(_) => -1,
    }
}

fn domain() -> String {
    // SAFETY: getuid cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

/// The one line the user runs once to put the door on the tailnet.
pub fn tailscale_serve_line(port: u16) -> String {
    format!("tailscale serve --bg --tcp={port} tcp://127.0.0.1:{port}")
}

/// Whether launchd holds this agent, running this binary with this argv.
pub fn installed(agent: &Agent, exe: &Path) -> bool {
    let on_disk = std::fs::read_to_string(agent.plist()).unwrap_or_default();
    on_disk.contains(&agent.program(exe))
        && launchctl(&["print", &format!("{}/{}", domain(), agent.label())]) == 0
}

/// Write the plist and load it. Returns the receipt line, or the failure.
pub fn install(home: &AgentsHome, agent: &Agent) -> Result<String, KeeperError> {
    let exe = crate::agent_binary::resolve();
    install_exe(home, agent, &exe)
}

/// [`install`] for a named binary: a caller run from a worktree build pins
/// the installed one.
pub fn install_exe(home: &AgentsHome, agent: &Agent, exe: &Path) -> Result<String, KeeperError> {
    let dir = launch_agents_dir();
    std::fs::create_dir_all(&dir).map_err(io_at(&dir))?;
    let remote = home.remote_dir();
    std::fs::create_dir_all(&remote).map_err(io_at(&remote))?;
    let plist = agent.plist();
    std::fs::write(&plist, render_plist(agent, exe, home)).map_err(io_at(&plist))?;
    let target = format!("{}/{}", domain(), agent.label());
    launchctl(&["bootout", &target]);
    // bootout settles asynchronously; an immediate bootstrap can lose to
    // the label still unloading (rc 5), so retry with a short backoff.
    let plist_arg = plist.display().to_string();
    let mut rc = -1;
    for attempt in 0..4u64 {
        rc = launchctl(&["bootstrap", &domain(), &plist_arg]);
        if rc == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250 * (attempt + 1)));
    }
    if rc != 0 {
        return Err(KeeperError::Bootstrap {
            domain: domain(),
            plist,
            rc,
        });
    }
    Ok(format!("installed {target} ({plist_arg})"))
}

/// Unload the agent and remove its plist.
pub fn uninstall(agent: &Agent) -> Result<String, KeeperError> {
    let target = format!("{}/{}", domain(), agent.label());
    launchctl(&["bootout", &target]);
    let plist = agent.plist();
    match std::fs::remove_file(&plist) {
        Ok(()) => Ok(format!("uninstalled {target}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(format!("{target} was not installed"))
        }
        Err(e) => Err(io_at(&plist)(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The door's agent keeps the label, file and argv a machine already
    // runs; the gateway's differs in all three.
    #[test]
    fn each_listener_gets_its_own_agent() {
        let home = AgentsHome::at("/tmp/a & b/agents");
        let exe = Path::new("/usr/local/bin/fno");
        let suffix = crate::launchd_labels::launchd_suffix();
        for (agent, stem, argv, log) in [
            (
                door(8725),
                "sh.fno.remote-door",
                "remote serve --port 8725",
                "door.log",
            ),
            (
                gateway(8726),
                "sh.fno.remote-gateway",
                "mux serve --gateway --port 8726",
                "gateway.log",
            ),
        ] {
            let plist = render_plist(&agent, exe, &home);
            assert_eq!(agent.label(), format!("{stem}.{suffix}"));
            assert!(agent
                .plist()
                .ends_with(format!("LaunchAgents/{stem}.plist")));
            let words: Vec<&str> = plist
                .split_once("<array>")
                .and_then(|(_, rest)| rest.split_once("</array>"))
                .map(|(words, _)| words.lines().map(str::trim).collect())
                .unwrap();
            let words: Vec<&str> = words
                .iter()
                .filter_map(|w| w.strip_prefix("<string>")?.strip_suffix("</string>"))
                .collect();
            assert_eq!(words.join(" "), format!("/usr/local/bin/fno {argv}"));
            assert!(plist.contains(&format!("/tmp/a &amp; b/agents/remote/{log}")));
        }
    }
}
