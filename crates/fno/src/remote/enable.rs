//! `fno config remote enable`, `enable --off` and `status`. Enable is one
//! pass over the steps a device needs: Tailscale, the gateway process, its
//! route, then a handshake through the listener. Each step looks before it
//! acts, so a second run changes nothing on a healthy machine and repairs a
//! broken one.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fno_agent::paths::AgentsHome;
use fno_agent::remote::channel::{self, ChannelError};
use fno_agent::remote::{door, keeper, pairing};
use serde_json::Value;

use super::state::{self, Facts, Problem, RemoteState, Report};
use super::tailnet::{Route, Tailnet};
use crate::proto::session_link::GatewayTarget;
use crate::serve::gateway_link::{GatewayLink, LinkError, DEFAULT_PORT, PATH};

/// How long enable waits for a fresh gateway to beat.
#[cfg(not(test))]
const START_WAIT: Duration = Duration::from_secs(10);
#[cfg(test)]
const START_WAIT: Duration = Duration::from_secs(1);
const PROBE_BOUND: Duration = Duration::from_secs(5);

/// Why the gateway did not install or answer.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error(transparent)]
    Keeper(#[from] keeper::KeeperError),
    #[error("only macOS has launchd; keep `fno mux serve --gateway` up with your init system")]
    NoLaunchd,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("the gateway's key: {0}")]
    Key(#[from] pairing::PairError),
    #[error("the gateway did not answer: {0}")]
    Link(#[from] LinkError),
    #[error("the gateway did not answer in {}s", PROBE_BOUND.as_secs())]
    Silent,
    #[error("the gateway let an unpaired key in")]
    Open,
}

/// The gateway process on this machine; tests inject one.
pub trait Gateway {
    fn port(&self) -> u16;
    fn installed(&self) -> bool;
    fn install(&mut self) -> Result<String, GatewayError>;
    fn uninstall(&mut self) -> Result<String, GatewayError>;
    /// Seconds since its last beat.
    fn beat_age_secs(&self) -> Option<u64>;
    /// Dial the listener with a key nobody paired: a healthy gateway
    /// answers the handshake and refuses it.
    fn probe(&self) -> Result<(), GatewayError>;
}

/// The real gateway, kept up by launchd.
pub struct Launchd<'a> {
    home: &'a AgentsHome,
    exe: PathBuf,
}

impl<'a> Launchd<'a> {
    pub fn new(home: &'a AgentsHome) -> Self {
        // The installed binary, never a worktree build that dies with its
        // worktree.
        let exe = crate::web_agent::resolve_binary(None).into();
        Self { home, exe }
    }

    fn agent(&self) -> keeper::Agent {
        keeper::gateway(DEFAULT_PORT)
    }
}

impl Gateway for Launchd<'_> {
    fn port(&self) -> u16 {
        DEFAULT_PORT
    }

    fn installed(&self) -> bool {
        cfg!(target_os = "macos") && keeper::installed(&self.agent(), &self.exe)
    }

    fn install(&mut self) -> Result<String, GatewayError> {
        if !cfg!(target_os = "macos") {
            return Err(GatewayError::NoLaunchd);
        }
        Ok(keeper::install_exe(self.home, &self.agent(), &self.exe)?)
    }

    fn uninstall(&mut self) -> Result<String, GatewayError> {
        let line = if cfg!(target_os = "macos") {
            keeper::uninstall(&self.agent())?
        } else {
            "stop `fno mux serve --gateway` in your init system".to_string()
        };
        // The stopped gateway's last beat would read as alive for minutes.
        match std::fs::remove_file(door::gateway_status_path(self.home)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(line),
        }
    }

    fn beat_age_secs(&self) -> Option<u64> {
        // No file, or one from a build that wrote another shape: no beat.
        let bytes = std::fs::read(door::gateway_status_path(self.home)).ok()?;
        let beat: door::DoorStatus = serde_json::from_slice(&bytes).ok()?;
        Some(pairing::now_unix().saturating_sub(beat.updated_at))
    }

    fn probe(&self) -> Result<(), GatewayError> {
        let gateway = pairing::load_or_create_daemon_key(self.home)?.public;
        let stranger = channel::generate_keypair().map_err(LinkError::Channel)?;
        let port = self.port();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let dial = async {
                let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .map_err(LinkError::WebSocket)?;
                let uri = format!("ws://127.0.0.1:{port}/");
                GatewayLink::open(
                    stream,
                    &uri,
                    &stranger,
                    &gateway,
                    b"",
                    GatewayTarget::Daemon,
                )
                .await
            };
            match tokio::time::timeout(PROBE_BOUND, dial).await {
                Err(_) => Err(GatewayError::Silent),
                Ok(Ok(_)) => Err(GatewayError::Open),
                Ok(Err(LinkError::Channel(ChannelError::Refused(_)))) => Ok(()),
                Ok(Err(e)) => Err(e.into()),
            }
        })
    }
}

/// The ntfy sink rows, whose `view_base_url` names this machine; tests
/// inject them.
pub trait Sinks {
    fn rows(&mut self) -> Result<Vec<Value>, SinkError>;
    fn write(&mut self, rows: &[Value]) -> Result<(), SinkError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    #[error("attention.sinks: {0}")]
    Read(crate::trusted_config::Fault),
    #[error("attention.sinks: {0}")]
    Write(String),
}

/// The trusted file's rows, through the same reader and writer as
/// `fno config set`. The write stays in this process: a row can hold a
/// private topic, and argv is world-readable.
pub struct ConfigSinks;

impl Sinks for ConfigSinks {
    fn rows(&mut self) -> Result<Vec<Value>, SinkError> {
        crate::setup_messaging::sink_rows().map_err(SinkError::Read)
    }

    fn write(&mut self, rows: &[Value]) -> Result<(), SinkError> {
        let value = serde_json::to_string(rows).expect("config rows serialize");
        let item = ("attention.sinks".to_string(), value);
        crate::config_cli::write::set::set_values(&[item], "global", None)
            .map(|_| ())
            .map_err(|refusal| SinkError::Write(refusal.message))
    }
}

fn want(gateway: &dyn Gateway) -> Route {
    Route {
        path: PATH.to_string(),
        port: gateway.port(),
    }
}

fn look(tailnet: &mut dyn Tailnet, gateway: &dyn Gateway) -> Facts {
    let status = tailnet.status();
    Facts {
        // An unreadable route list reads as no route, which names the step.
        routes: match &status {
            Ok(_) => tailnet.routes().unwrap_or_default(),
            Err(_) => Vec::new(),
        },
        tailnet: status,
        want: want(gateway),
        installed: gateway.installed(),
        beat_age_secs: gateway.beat_age_secs(),
    }
}

/// `fno config remote status`.
pub fn status(tailnet: &mut dyn Tailnet, gateway: &dyn Gateway) -> Report {
    state::judge(&look(tailnet, gateway))
}

/// The report for a step that failed while enable ran.
fn stopped(facts: &Facts, state: RemoteState, problem: Problem, changes: Vec<String>) -> Report {
    Report {
        state,
        problem: Some(problem),
        changes,
        ..state::judge(facts)
    }
}

/// `fno config remote enable`.
pub fn enable(
    tailnet: &mut dyn Tailnet,
    gateway: &mut dyn Gateway,
    sinks: &mut dyn Sinks,
) -> Report {
    let mut changes = Vec::new();
    let facts = look(tailnet, gateway);
    if let Some((state, problem)) = state::tailnet_problem(&facts.tailnet) {
        return stopped(&facts, state, problem, changes);
    }
    // A gateway that beats needs no agent from here, whoever keeps it up:
    // that is how Linux runs one.
    if !facts.beating() {
        match gateway.install() {
            Ok(line) => {
                changes.push(line);
                if !beats(gateway) {
                    let problem = Problem {
                        step: "gateway",
                        detail: format!(
                            "installed, and it did not report within {}s",
                            START_WAIT.as_secs()
                        ),
                        fix: "read remote/gateway.log under the agents home, then run `fno config remote enable` again".into(),
                    };
                    return stopped(&facts, RemoteState::Failed, problem, changes);
                }
            }
            Err(e) => {
                let problem = Problem {
                    step: "gateway",
                    detail: e.to_string(),
                    fix: "fno mux serve --gateway".into(),
                };
                return stopped(&facts, RemoteState::Failed, problem, changes);
            }
        }
    }
    if !facts.routed() {
        if let Err(e) = tailnet.install_route(&facts.want) {
            let problem = Problem {
                step: "route",
                detail: e.to_string(),
                fix: facts.want.command(),
            };
            return stopped(&facts, RemoteState::Degraded, problem, changes);
        }
        changes.push(format!("routed {PATH} to 127.0.0.1:{}", facts.want.port));
    }
    if let Some(name) = facts
        .tailnet
        .as_ref()
        .ok()
        .and_then(|t| t.dns_name.as_ref())
    {
        changes.extend(repair_sinks(sinks, name));
    }
    let facts = look(tailnet, gateway);
    let mut report = state::judge(&facts);
    if report.state == RemoteState::Running {
        if let Err(e) = gateway.probe() {
            let problem = Problem {
                step: "gateway health",
                detail: e.to_string(),
                fix: "fno config remote enable --off, then fno config remote enable".into(),
            };
            return stopped(&facts, RemoteState::Failed, problem, changes);
        }
    }
    report.changes = changes;
    report
}

/// Whether the gateway just installed reports within [`START_WAIT`].
fn beats(gateway: &dyn Gateway) -> bool {
    let until = Instant::now() + START_WAIT;
    // The file can hold the beat of the process this install replaced.
    let fresh = |g: &dyn Gateway| {
        g.beat_age_secs()
            .is_some_and(|age| age <= START_WAIT.as_secs())
    };
    while !fresh(gateway) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
    }
    fresh(gateway)
}

/// `fno config remote enable --off`: the route first, so nothing on the
/// tailnet points at a port the next process could take.
pub fn disable(tailnet: &mut dyn Tailnet, gateway: &mut dyn Gateway) -> Report {
    let mut changes = Vec::new();
    let facts = look(tailnet, gateway);
    if facts.routed() {
        if let Err(e) = tailnet.remove_route(&facts.want) {
            let problem = Problem {
                step: "route",
                detail: e.to_string(),
                fix: format!("tailscale serve --https=443 --set-path={PATH} off"),
            };
            return stopped(&facts, RemoteState::Degraded, problem, changes);
        }
        changes.push(format!("removed the {PATH} route"));
    }
    match gateway.uninstall() {
        Ok(line) => changes.push(line),
        Err(e) => {
            let problem = Problem {
                step: "gateway",
                detail: e.to_string(),
                fix: "fno config remote enable --off".into(),
            };
            return stopped(&facts, RemoteState::Failed, problem, changes);
        }
    }
    let mut report = status(tailnet, gateway);
    report.changes = changes;
    report
}

/// What a rename did to the ntfy rows.
#[derive(Debug, PartialEq)]
enum Repair {
    Nothing,
    Rewrite(Vec<Value>),
    /// The live name would send a phone to itself.
    Loopback,
}

/// One ntfy row's page address.
#[derive(serde::Deserialize)]
struct ViewRow {
    #[serde(rename = "type")]
    kind: String,
    view_base_url: String,
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `url` moved to `name` when it names another machine on a tailnet; an
/// address the user pointed anywhere else is theirs.
fn renamed(url: &str, name: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find([':', '/']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    (host != name && host.ends_with(".ts.net")).then(|| format!("{scheme}://{name}{tail}"))
}

/// Point stale ntfy `view_base_url` rows at `name`.
fn repair(rows: &[Value], name: &str) -> Repair {
    let mut next = rows.to_vec();
    let mut moved = false;
    for row in &mut next {
        // Other sink kinds carry no such address and do not parse.
        let Ok(view) = serde_json::from_value::<ViewRow>(row.clone()) else {
            continue;
        };
        let Some(url) = renamed(&view.view_base_url, name).filter(|_| view.kind == "ntfy") else {
            continue;
        };
        if is_loopback(name) {
            return Repair::Loopback;
        }
        if let Some(fields) = row.as_object_mut() {
            fields.insert("view_base_url".into(), Value::String(url));
            moved = true;
        }
    }
    if moved {
        Repair::Rewrite(next)
    } else {
        Repair::Nothing
    }
}

/// [`repair`] on the real rows; the line that says what happened. A failure
/// here leaves the gateway reachable, so it is a line and not a state.
fn repair_sinks(sinks: &mut dyn Sinks, name: &str) -> Option<String> {
    let done = sinks.rows().and_then(|rows| match repair(&rows, name) {
        Repair::Nothing => Ok(None),
        Repair::Loopback => Ok(Some(format!(
            "ntfy view_base_url left as it was: {name} is a loopback name, which a phone cannot reach"
        ))),
        Repair::Rewrite(next) => sinks
            .write(&next)
            .map(|()| Some(format!("ntfy view_base_url now names {name}"))),
    });
    done.unwrap_or_else(|e| Some(format!("ntfy view_base_url not checked: {e}")))
}

#[cfg(test)]
#[path = "enable_tests.rs"]
mod tests;
