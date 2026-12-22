//! Read-only phone-link diagnostics. Never install a route or change invites.
use crate::remote::tailnet::{CliTailnet, Route, Tailnet};
use crate::trusted_config::TrustedFile;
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
    #[error("missing owner invite: use fno config set web.invites to add your tailnet login with scope '*' and role 'owner'; preserve every existing row")]
    Invite,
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
        return Err(LinkError::Invite);
    }
    Ok(format!("https://{name}/phone/app"))
}
