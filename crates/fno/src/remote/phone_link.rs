//! Read-only phone-link diagnostics. Never install a route or change invites.
use crate::remote::tailnet::{CliTailnet, Route, Tailnet};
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
