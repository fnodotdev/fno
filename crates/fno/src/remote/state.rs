//! What `fno config remote status` says. One pure fold turns the facts read
//! this moment into one of seven states, the step that failed and the
//! command that fixes it. Nothing here is stored, so a status never repeats
//! an old answer.

use serde::Serialize;

use super::tailnet::{Backend, Route, TailnetError, TailnetStatus};
use crate::serve::gateway_link::PATH;

/// A gateway beats every 60 seconds; two missed beats read as dead.
const BEAT_FRESH_SECS: u64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteState {
    /// Nothing installed.
    Disabled,
    /// Installed, with no beat yet.
    Starting,
    /// This machine is signed out of Tailscale.
    NeedsLogin,
    /// Signed in, waiting for a tailnet admin to approve the machine.
    NeedsTailnetApproval,
    /// A paired device can connect.
    Running,
    /// The gateway is up and a device cannot reach it.
    Degraded,
    /// The gateway is down, or this machine has no working Tailscale.
    Failed,
}

impl RemoteState {
    fn word(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Starting => "starting",
            Self::NeedsLogin => "needs_login",
            Self::NeedsTailnetApproval => "needs_tailnet_approval",
            Self::Running => "running",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
        }
    }
}

/// The step that stands between a device and this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub step: &'static str,
    pub detail: String,
    pub fix: String,
}

/// One answer, for the screen and for `--json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub state: RemoteState,
    pub tailnet_name: Option<String>,
    /// Where a paired device connects. It holds no secret.
    pub url: Option<String>,
    pub routes: Vec<Route>,
    /// Seconds since the gateway last beat.
    pub beat_age_secs: Option<u64>,
    #[serde(flatten)]
    pub problem: Option<Problem>,
    /// What this run changed, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
}

/// What one look at the machine found.
pub struct Facts {
    pub tailnet: Result<TailnetStatus, TailnetError>,
    pub routes: Vec<Route>,
    /// The gateway's own route.
    pub want: Route,
    /// Whether launchd holds the gateway.
    pub installed: bool,
    pub beat_age_secs: Option<u64>,
}

impl Facts {
    pub fn beating(&self) -> bool {
        self.beat_age_secs.is_some_and(|age| age < BEAT_FRESH_SECS)
    }

    pub fn routed(&self) -> bool {
        self.routes.contains(&self.want)
    }
}

/// Why the tailnet cannot carry a gateway yet, or None.
pub fn tailnet_problem(
    tailnet: &Result<TailnetStatus, TailnetError>,
) -> Option<(RemoteState, Problem)> {
    let problem = |step, detail: String, fix: &str| Problem {
        step,
        detail,
        fix: fix.to_string(),
    };
    let status = match tailnet {
        Ok(status) => status,
        Err(e) => {
            let fix = "install Tailscale from https://tailscale.com/download, then check `tailscale status`";
            return Some((
                RemoteState::Failed,
                problem("tailscale", e.to_string(), fix),
            ));
        }
    };
    match &status.backend {
        Backend::Running if status.dns_name.is_some() => None,
        Backend::Running => Some((
            RemoteState::Degraded,
            problem(
                "tailnet name",
                "this machine has no tailnet DNS name".into(),
                "turn on MagicDNS at https://login.tailscale.com/admin/dns",
            ),
        )),
        Backend::NeedsLogin => Some((
            RemoteState::NeedsLogin,
            problem(
                "tailscale login",
                "this machine is signed out of Tailscale".into(),
                "tailscale up",
            ),
        )),
        Backend::NeedsMachineAuth => Some((
            RemoteState::NeedsTailnetApproval,
            problem(
                "tailnet approval",
                "a tailnet admin has not approved this machine".into(),
                "approve it at https://login.tailscale.com/admin/machines",
            ),
        )),
        Backend::Other(word) => Some((
            RemoteState::Degraded,
            problem(
                "tailscale",
                format!("Tailscale reports {word:?}"),
                "tailscale up",
            ),
        )),
    }
}

/// The state those facts add up to, first broken step first.
pub fn judge(facts: &Facts) -> Report {
    let (state, problem) = verdict(facts).unwrap_or((RemoteState::Running, None));
    let name = facts.tailnet.as_ref().ok().and_then(|t| t.dns_name.clone());
    Report {
        state,
        url: name.as_ref().map(|name| format!("https://{name}{PATH}")),
        tailnet_name: name,
        routes: facts.routes.clone(),
        beat_age_secs: facts.beat_age_secs,
        problem,
        changes: Vec::new(),
    }
}

fn verdict(facts: &Facts) -> Option<(RemoteState, Option<Problem>)> {
    const ENABLE: &str = "fno config remote enable";
    let broken = |state, step, detail: &str, fix: &str| {
        let problem = Problem {
            step,
            detail: detail.to_string(),
            fix: fix.to_string(),
        };
        Some((state, Some(problem)))
    };
    if !facts.installed && !facts.routed() && !facts.beating() {
        return broken(
            RemoteState::Disabled,
            "gateway",
            "remote reach is off",
            ENABLE,
        );
    }
    if let Some((state, problem)) = tailnet_problem(&facts.tailnet) {
        return Some((state, Some(problem)));
    }
    if !facts.beating() {
        return match facts.beat_age_secs {
            None if facts.installed => broken(
                RemoteState::Starting,
                "gateway",
                "installed, and it has not reported yet",
                "run `fno config remote status` again in a minute; if this stays, read remote/gateway.log under the agents home",
            ),
            _ => broken(
                RemoteState::Failed,
                "gateway",
                "the gateway process is not running; its log is remote/gateway.log under the agents home",
                ENABLE,
            ),
        };
    }
    if !facts.routed() {
        return broken(
            RemoteState::Degraded,
            "route",
            "the tailnet name does not reach the gateway",
            ENABLE,
        );
    }
    if !facts.tailnet.as_ref().is_ok_and(|t| t.certificate) {
        return broken(
            RemoteState::Degraded,
            "certificate",
            "the tailnet gives this machine no HTTPS certificate",
            "turn on HTTPS certificates at https://login.tailscale.com/admin/dns",
        );
    }
    None
}

/// Print a report. Exit 0 when the machine is where the command meant it to
/// be: running, starting or off.
pub fn print(report: &Report, json: bool) -> i32 {
    if json {
        println!(
            "{}",
            serde_json::to_string(report).expect("a report serializes")
        );
    } else {
        for change in &report.changes {
            println!("{change}");
        }
        println!("remote: {}", report.state.word());
        if let (RemoteState::Running, Some(url)) = (report.state, &report.url) {
            println!("  reachable at {url}");
            println!("  pair a device with `fno config remote pair`");
        }
        if let Some(p) = &report.problem {
            println!("  {}: {}", p.step, p.detail);
            println!("  fix: {}", p.fix);
        }
    }
    match report.state {
        RemoteState::Running | RemoteState::Starting | RemoteState::Disabled => 0,
        _ => 1,
    }
}
