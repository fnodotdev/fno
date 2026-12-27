//! Read-only phone-link diagnostics. Never install a route or change invites.
use crate::remote::tailnet::{Backend, CliTailnet, Route, Tailnet};
use crate::trusted_config::{Rows, TrustedFile, TrustedKey};
use crate::web_invites::{InviteSource, Role};

pub(crate) fn status() {
    match link(&mut CliTailnet, &TrustedFile::from_env()) {
        Ok(url) => {
            println!("  phone:   {url}");
            if let Some(qr) = fno_agent::remote::pairing::render_qr(&url) {
                println!("{qr}");
            }
        }
        Err(reason) => println!("  phone:   {reason}"),
    }
}
/// The URL a start print shows. The access code rides only to a terminal: a
/// launchd bridge sends stdout to a log file, and a log is not a secret store.
pub(crate) fn printed_bridge_url(base: &str, token: &str, terminal: bool) -> String {
    if terminal {
        crate::web_core::bridge_url(base, "/", "", token)
    } else {
        format!("{base}/")
    }
}

/// The start-print lines for other devices. Read-only: the route command is
/// printed for the user to run, never installed here. `url_at` adds the
/// token, so this never sees it.
pub(crate) fn board_lines(
    tailnet: &mut impl Tailnet,
    port: u16,
    url_at: impl Fn(&str) -> String,
) -> Vec<String> {
    let Ok(status) = tailnet.status() else {
        return Vec::new();
    };
    let Some(name) = status.dns_name else {
        return Vec::new();
    };
    let (state, fix) = match &status.backend {
        Backend::Running => ("", ""),
        Backend::NeedsLogin => ("NeedsLogin", "Run: tailscale up"),
        Backend::NeedsMachineAuth => (
            "NeedsMachineAuth",
            "Ask a tailnet admin to approve this machine",
        ),
        Backend::Other(word) => (word.as_str(), "Run: tailscale up"),
    };
    if !state.is_empty() {
        return vec![format!(
            "  other devices: Tailscale is not running (state {state}). {fix}"
        )];
    }
    let Ok(routes) = tailnet.routes() else {
        return Vec::new();
    };
    if let Some(route) = routes.iter().find(|r| r.port == port) {
        let prefix = if route.path == "/" {
            ""
        } else {
            route.path.as_str()
        };
        return vec![format!(
            "  other devices (tailnet, read-only): {}",
            url_at(&format!("https://{name}{prefix}"))
        )];
    }
    // A held "/" is the user's other route: offer a path beside it.
    let path = if routes.iter().any(|r| r.path == "/") {
        "/fno"
    } else {
        "/"
    };
    let cmd = Route {
        path: path.into(),
        port,
    }
    .command();
    vec![format!(
        "  other devices: Tailscale is up, but no tailscale serve route reaches port {port}. To add one, run: {cmd}"
    )]
}

#[derive(Debug, thiserror::Error)]
enum LinkError {
    #[error("{0}")]
    Tailnet(#[from] crate::remote::tailnet::TailnetError),
    #[error("tailnet name unavailable: run tailscale status")]
    Name,
    #[error("missing phone route: {0}")]
    Route(String),
    #[error("attention door is not answering on loopback port {0}: start fno mux serve --web --attention-api --attention-port {0}")]
    Door(u16),
    #[error("missing owner invite: {0}")]
    Invite(String),
}
fn invite_command(file: &TrustedFile) -> String {
    let mut rows = match file.rows(TrustedKey::WebInvites) {
        Rows::List(rows) => rows
            .into_iter()
            .map(|row| serde_json::to_value(row).expect("TOML row serializes"))
            .collect::<Vec<_>>(),
        Rows::Absent => Vec::new(),
        Rows::Invalid(_) => return "trusted web.invites is invalid; repair that list first".into(),
    };
    rows.push(serde_json::json!({"email":"<tailnet-login>","scope":"*","role":"owner"}));
    let json = serde_json::to_string(&rows).expect("invite rows serialize");
    format!(
        "replace <tailnet-login> in: fno config set web.invites '{}'",
        json.replace('\'', "'\\''")
    )
}
fn link(tailnet: &mut impl Tailnet, file: &TrustedFile) -> Result<String, LinkError> {
    let name = tailnet.status()?.dns_name.ok_or(LinkError::Name)?;
    let route = tailnet
        .routes()?
        .into_iter()
        .find(|r| r.path == "/phone")
        .ok_or_else(|| {
            LinkError::Route(
                Route {
                    path: "/phone".into(),
                    port: crate::attention_api::DEFAULT_ATTENTION_PORT,
                }
                .command(),
            )
        })?;
    if !crate::web_core::tcp_answers("127.0.0.1", route.port) {
        return Err(LinkError::Door(route.port));
    }
    let (invites, _) = InviteSource::at_bind(file.clone(), &[]);
    if !invites
        .read()
        .list()
        .is_some_and(|rows| rows.iter().any(|r| r.scope == "*" && r.role == Role::Owner))
    {
        return Err(LinkError::Invite(invite_command(file)));
    }
    Ok(format!("https://{name}/phone/app"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn board_lines_print_the_tailnet_address_or_the_command_and_never_install() {
        let at = |b: &str| format!("{b}/#t=T");
        let mut t = crate::remote::tailnet::FakeTailnet::up("demo.tail.ts.net");
        t.routes.push(Route {
            path: "/".into(),
            port: 8722,
        });
        assert_eq!(
            board_lines(&mut t, 8722, at),
            ["  other devices (tailnet, read-only): https://demo.tail.ts.net/#t=T"]
        );
        let held = board_lines(&mut t, 9000, at).join("\n");
        assert!(held.contains("--set-path=/fno") && held.contains("127.0.0.1:9000"));
        t.routes.clear();
        assert!(board_lines(&mut t, 9000, at)
            .join("")
            .contains("tailscale serve --bg http://127.0.0.1:9000"));
        assert_eq!(
            printed_bridge_url("https://h", "SECRET", true),
            "https://h/#t=SECRET"
        );
        assert_eq!(
            printed_bridge_url("https://h", "SECRET", false),
            "https://h/"
        );
        t.status.as_mut().unwrap().backend = Backend::Other("Stopped".into());
        let stopped = board_lines(&mut t, 9000, at).join("");
        assert!(stopped.contains("state Stopped") && stopped.contains("tailscale up"));
        t.status = None;
        assert!(board_lines(&mut t, 9000, at).is_empty());
        assert_eq!(t.installs, 0);
    }

    #[test]
    fn phone_link_reports_missing_steps_without_changing_routes_or_invites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[[web.invites]]\nemail='reader@example.test'\nscope='*'\nrole='viewer'\n";
        std::fs::write(&path, original).unwrap();
        let file = TrustedFile::Global(path.clone());
        let mut tailnet = crate::remote::tailnet::FakeTailnet::up("demo.tail.ts.net");
        assert!(link(&mut tailnet, &file)
            .unwrap_err()
            .to_string()
            .contains("tailscale serve"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tailnet.routes.push(Route {
            path: "/phone".into(),
            port: listener.local_addr().unwrap().port(),
        });
        let hint = link(&mut tailnet, &file).unwrap_err().to_string();
        assert!(hint.contains("reader@example.test"));
        assert!(hint.contains("fno config set web.invites"));
        assert!(hint.contains("<tailnet-login>"));
        std::fs::write(&path,format!("{original}[[web.invites]]\nemail='operator@example.test'\nscope='*'\nrole='owner'\n")).unwrap();
        assert_eq!(
            link(&mut tailnet, &file).unwrap(),
            "https://demo.tail.ts.net/phone/app"
        );
        assert_eq!(tailnet.installs, 0);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with(original));
    }
}
