//! Shared Tailscale access for fno's remote surfaces.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetStatus {
    pub backend_state: String,
    pub dns_name: String,
    pub login: String,
    pub cert_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub path: String,
    pub port: u16,
}

#[derive(Debug, thiserror::Error)]
pub enum TailnetError {
    #[error("tailscale: {0}")]
    Command(String),
    #[error("tailscale status: {0}")]
    Parse(String),
}

pub trait Tailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError>;
    fn routes(&mut self) -> Result<Vec<Route>, TailnetError>;
    fn install_route(&mut self, route: Route) -> Result<String, TailnetError>;
    fn remove_route(&mut self, route: Route) -> Result<(), TailnetError>;
}

#[derive(Deserialize, Default)]
struct StatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    self_: SelfJson,
    #[serde(rename = "CertDomains", default)]
    cert_domains: Vec<String>,
}

#[derive(Deserialize, Default)]
struct SelfJson {
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "LoginName", default)]
    login: String,
}

pub struct CliTailnet;
impl Tailnet for CliTailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError> {
        let out = crate::process_admission::output_bounded(
            std::process::Command::new("tailscale").args(["status", "--json"]), 30,
        ).map_err(|e| TailnetError::Command(e.to_string()))?;
        if !out.status.success() {
            return Err(TailnetError::Command(String::from_utf8_lossy(&out.stderr).trim().into()));
        }
        let parsed: StatusJson = serde_json::from_slice(&out.stdout)
            .map_err(|e| TailnetError::Parse(e.to_string()))?;
        Ok(TailnetStatus { backend_state: parsed.backend_state,
            dns_name: parsed.self_.dns_name.trim_end_matches('.').to_string(),
            login: parsed.self_.login, cert_domains: parsed.cert_domains })
    }
    fn routes(&mut self) -> Result<Vec<Route>, TailnetError> {
        let out = crate::process_admission::output_bounded(
            std::process::Command::new("tailscale").args(["serve", "status", "--json"]), 30,
        ).map_err(|e| TailnetError::Command(e.to_string()))?;
        if !out.status.success() { return Err(TailnetError::Command(String::from_utf8_lossy(&out.stderr).trim().into())); }
        Ok(Vec::new())
    }
    fn install_route(&mut self, route: Route) -> Result<String, TailnetError> {
        let out = crate::process_admission::output_bounded(
            std::process::Command::new("tailscale").args(["serve", "--bg", &format!("--set-path={}", route.path), &format!("http://127.0.0.1:{}", route.port)]), 30,
        ).map_err(|e| TailnetError::Command(e.to_string()))?;
        if !out.status.success() { return Err(TailnetError::Command(String::from_utf8_lossy(&out.stderr).trim().into())); }
        Ok(String::from_utf8_lossy(&out.stdout).trim().into())
    }
    fn remove_route(&mut self, route: Route) -> Result<(), TailnetError> {
        let out = crate::process_admission::output_bounded(
            std::process::Command::new("tailscale").args(["serve", "--https=443", "--set-path", &route.path, "off"]), 30,
        ).map_err(|e| TailnetError::Command(e.to_string()))?;
        if !out.status.success() { return Err(TailnetError::Command(String::from_utf8_lossy(&out.stderr).trim().into())); }
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeTailnet { pub status: Option<TailnetStatus>, pub installed: Vec<Route> }
impl Tailnet for FakeTailnet {
    fn status(&mut self) -> Result<TailnetStatus, TailnetError> { self.status.clone().ok_or_else(|| TailnetError::Command("no fake status".into())) }
    fn routes(&mut self) -> Result<Vec<Route>, TailnetError> { Ok(self.installed.clone()) }
    fn install_route(&mut self, route: Route) -> Result<String, TailnetError> { self.installed.push(route); Ok(String::new()) }
    fn remove_route(&mut self, route: Route) -> Result<(), TailnetError> { self.installed.retain(|r| r != &route); Ok(()) }
}
