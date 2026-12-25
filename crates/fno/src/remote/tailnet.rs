//! The one Tailscale adapter: this machine's place on the tailnet, and the
//! `tailscale serve` routes that put a loopback port on its name. Every
//! call is one bounded `tailscale` child; tests inject [`FakeTailnet`].

use std::collections::HashMap;
use std::process::Command;

use serde::Deserialize;

/// The most a status read may take: a stopped daemon would park the caller.
const READ_SECS: u64 = 10;
/// The most a route change may take. With HTTPS off for the tailnet, the
/// CLI prints a consent link and waits.
const WRITE_SECS: u64 = 30;

/// Tailscale's own word for how far along this machine is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    Running,
    NeedsLogin,
    /// Logged in, and an admin has yet to approve the machine.
    NeedsMachineAuth,
    /// `Stopped`, `Starting`, `NoState`, or a word this build predates.
    Other(String),
}

impl From<String> for Backend {
    fn from(word: String) -> Self {
        match word.as_str() {
            "Running" => Self::Running,
            "NeedsLogin" => Self::NeedsLogin,
            "NeedsMachineAuth" => Self::NeedsMachineAuth,
            _ => Self::Other(word),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetStatus {
    pub backend: Backend,
    /// This machine's DNS name, with no trailing dot.
    pub dns_name: Option<String>,
    /// The login this machine is signed in as.
    pub login: Option<String>,
    /// Whether the tailnet gives this machine an HTTPS certificate.
    pub certificate: bool,
}

/// One path on this machine's HTTPS name, proxied to a loopback port.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Route {
    /// `/` is the whole name; anything else is stripped before the proxy.
    pub path: String,
    pub port: u16,
}

impl Route {
    fn target(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The command that installs this route by hand.
    pub fn command(&self) -> String {
        format!("tailscale {}", self.serve_args().join(" "))
    }

    fn serve_args(&self) -> Vec<String> {
        let mut args = vec!["serve".to_string(), "--bg".to_string()];
        if self.path != "/" {
            args.push("--https=443".to_string());
            args.push(format!("--set-path={}", self.path));
        }
        args.push(self.target());
        args
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TailnetError {
    #[error("tailscale did not run: {0}")]
    Run(#[from] std::io::Error),
    #[error("tailscale: {0}")]
    Refused(String),
    #[error("tailscale printed JSON this build cannot read: {0}")]
    Unreadable(#[from] serde_json::Error),
}

pub trait Tailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError>;
    /// The routes on this machine's HTTPS name that reach a loopback port.
    fn routes(&mut self) -> Result<Vec<Route>, TailnetError>;
    /// Install one route and return what `tailscale` printed. Other routes
    /// stay.
    fn install_route(&mut self, route: &Route) -> Result<String, TailnetError>;
    fn remove_route(&mut self, route: &Route) -> Result<(), TailnetError>;
}

/// The slice of `tailscale status --json` read here.
#[derive(Deserialize)]
struct StatusJson {
    #[serde(rename = "BackendState", default)]
    backend: String,
    #[serde(rename = "Self", default)]
    own: Option<SelfJson>,
    /// The login profiles the peers and this machine point at by id.
    #[serde(rename = "User", default)]
    users: Option<HashMap<String, UserJson>>,
    #[serde(rename = "CertDomains", default)]
    cert_domains: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct SelfJson {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "UserID", default)]
    user_id: u64,
}

#[derive(Deserialize)]
struct UserJson {
    #[serde(rename = "LoginName", default)]
    login: String,
}

/// The slice of `tailscale serve status --json` read here.
#[derive(Deserialize)]
struct ServeJson {
    #[serde(rename = "Web", default)]
    web: Option<HashMap<String, WebJson>>,
}

#[derive(Deserialize)]
struct WebJson {
    #[serde(rename = "Handlers", default)]
    handlers: Option<HashMap<String, HandlerJson>>,
}

#[derive(Deserialize)]
struct HandlerJson {
    #[serde(rename = "Proxy", default)]
    proxy: String,
}

/// Read one `tailscale status --json` answer.
pub(crate) fn parse_status(json: &[u8]) -> Result<TailnetStatus, TailnetError> {
    let parsed: StatusJson = serde_json::from_slice(json)?;
    let users = parsed.users.unwrap_or_default();
    let login = parsed
        .own
        .as_ref()
        .and_then(|own| users.get(&own.user_id.to_string()))
        .map(|user| user.login.clone())
        .filter(|login| !login.is_empty());
    let dns_name = parsed
        .own
        .map(|own| own.dns_name.trim_end_matches('.').to_string())
        .filter(|name| !name.is_empty());
    Ok(TailnetStatus {
        backend: parsed.backend.into(),
        dns_name,
        login,
        certificate: parsed.cert_domains.is_some_and(|d| !d.is_empty()),
    })
}

fn parse_routes(json: &[u8]) -> Result<Vec<Route>, TailnetError> {
    // A machine that serves nothing prints `null` or `{}`.
    let parsed: Option<ServeJson> = serde_json::from_slice(json)?;
    let hosts = parsed.and_then(|serve| serve.web).unwrap_or_default();
    let mut routes: Vec<Route> = hosts
        .into_iter()
        .filter(|(host, _)| host.ends_with(":443"))
        .flat_map(|(_, web)| web.handlers.unwrap_or_default())
        .filter_map(|(path, handler)| {
            let port = handler.proxy.strip_prefix("http://127.0.0.1:")?;
            let port = port.trim_end_matches('/').parse().ok()?;
            Some(Route { path, port })
        })
        .collect();
    routes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(routes)
}

/// The real adapter.
pub struct CliTailnet;

fn tailscale<S: AsRef<std::ffi::OsStr>>(args: &[S], secs: u64) -> Result<Vec<u8>, TailnetError> {
    let out = crate::process_admission::output_bounded(Command::new("tailscale").args(args), secs)?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(TailnetError::Refused(
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    ))
}

impl Tailnet for CliTailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError> {
        parse_status(&tailscale(&["status", "--json"], READ_SECS)?)
    }

    fn routes(&mut self) -> Result<Vec<Route>, TailnetError> {
        parse_routes(&tailscale(&["serve", "status", "--json"], READ_SECS)?)
    }

    fn install_route(&mut self, route: &Route) -> Result<String, TailnetError> {
        let out = tailscale(&route.serve_args(), WRITE_SECS)?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    fn remove_route(&mut self, route: &Route) -> Result<(), TailnetError> {
        let path = format!("--set-path={}", route.path);
        tailscale(&["serve", "--https=443", &path, "off"], WRITE_SECS).map(|_| ())
    }
}

/// A tailnet a test holds in memory.
#[cfg(test)]
pub struct FakeTailnet {
    /// None answers like a machine with no `tailscale`.
    pub status: Option<TailnetStatus>,
    pub routes: Vec<Route>,
    pub installs: usize,
}

#[cfg(test)]
impl FakeTailnet {
    pub fn up(dns_name: &str) -> Self {
        Self {
            status: Some(TailnetStatus {
                backend: Backend::Running,
                dns_name: Some(dns_name.to_string()),
                login: Some("me@example.com".into()),
                certificate: true,
            }),
            routes: Vec::new(),
            installs: 0,
        }
    }
}

#[cfg(test)]
impl Tailnet for FakeTailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError> {
        self.status
            .clone()
            .ok_or_else(|| TailnetError::Run(std::io::ErrorKind::NotFound.into()))
    }

    fn routes(&mut self) -> Result<Vec<Route>, TailnetError> {
        Ok(self.routes.clone())
    }

    fn install_route(&mut self, route: &Route) -> Result<String, TailnetError> {
        self.installs += 1;
        self.routes.push(route.clone());
        Ok(String::new())
    }

    fn remove_route(&mut self, route: &Route) -> Result<(), TailnetError> {
        self.routes.retain(|r| r != route);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shapes Tailscale 1.104 prints: the login sits in the User map
    // under Self.UserID, and a logged-out machine carries nulls.
    #[test]
    fn status_and_routes_read_what_tailscale_prints() {
        let up = br#"{"BackendState":"Running","Self":{"DNSName":"mac.tail1.ts.net.","UserID":42},
            "User":{"42":{"LoginName":"me@example.com"},"7":{"LoginName":"other@example.com"}},
            "CertDomains":["mac.tail1.ts.net"]}"#;
        assert_eq!(
            parse_status(up).unwrap(),
            FakeTailnet::up("mac.tail1.ts.net").status.unwrap()
        );
        let out = br#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","UserID":0},"User":null,"CertDomains":null}"#;
        assert_eq!(
            parse_status(out).unwrap(),
            TailnetStatus {
                backend: Backend::NeedsLogin,
                dns_name: None,
                login: None,
                certificate: false,
            }
        );

        let serve = br#"{"TCP":{"443":{"HTTPS":true}},"Web":{
            "mac.tail1.ts.net:443":{"Handlers":{"/gateway":{"Proxy":"http://127.0.0.1:8726"},"/":{"Proxy":"http://127.0.0.1:8722"},"/docs":{"Path":"/srv"}}},
            "mac.tail1.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9000"}}}}}"#;
        let route = |path: &str, port| Route {
            path: path.into(),
            port,
        };
        assert_eq!(
            parse_routes(serve).unwrap(),
            [route("/", 8722), route("/gateway", 8726)]
        );
        for empty in [&b"null"[..], b"{}"] {
            assert!(parse_routes(empty).unwrap().is_empty());
        }
        assert_eq!(
            route("/gateway", 8726).command(),
            "tailscale serve --bg --https=443 --set-path=/gateway http://127.0.0.1:8726"
        );
        assert_eq!(
            route("/", 8722).command(),
            "tailscale serve --bg http://127.0.0.1:8722"
        );
    }
}
