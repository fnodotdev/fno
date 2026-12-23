//! A gateway constructs link identities and prompt keys from the local mux.
use super::gateway_bridge::connect;
use crate::proto::{
    self,
    session_link::{ActReceipt, ActReply},
    ClientMsg, LinkHello, ServerMsg,
};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub(super) enum LinkError {
    #[error("pane listing unavailable")]
    Listing,
    #[error("pane unavailable")]
    Missing,
}

pub(super) async fn hello(session: &str, pane: u64, device: &str) -> Result<LinkHello, LinkError> {
    let socket = proto::socket_path(session).map_err(|_| LinkError::Listing)?;
    let session = session.to_owned();
    let panes = tokio::task::spawn_blocking(move || super::share::list_panes(&socket, &session))
        .await
        .map_err(|_| LinkError::Listing)?
        .map_err(|_| LinkError::Listing)?;
    let row = panes
        .iter()
        .find(|p| p.pane_id == pane)
        .ok_or(LinkError::Missing)?;
    let pid = row.child_pid.ok_or(LinkError::Missing)?;
    Ok(LinkHello {
        name: format!("device from {device}"),
        pane,
        identity: format!("pid:{pid}"),
        rows: 0,
        cols: 0,
    })
}

pub(super) async fn answer(
    session: &str,
    pane: u64,
    fingerprint: [u8; 32],
    option: u32,
    device: &str,
) -> ActReply {
    match tokio::time::timeout(
        Duration::from_secs(5),
        answer_inner(session, pane, fingerprint, option, device),
    )
    .await
    {
        Ok(reply) => reply,
        Err(_) => ActReply::Unknown,
    }
}

async fn answer_inner(
    session: &str,
    pane: u64,
    fingerprint: [u8; 32],
    option: u32,
    device: &str,
) -> ActReply {
    let refused = |reason: String| ActReply::Refused { reason };
    let link = match hello(session, pane, device).await {
        Ok(h) => h,
        Err(e) => return refused(e.to_string()),
    };
    let mut mux = match connect(session).await {
        Ok(s) => s,
        Err(e) => return refused(e.to_string()),
    };
    if let Err(e) = proto::write_msg(
        &mut mux,
        &ClientMsg::Attach {
            proto: proto::PROTO_VERSION,
            build: proto::BUILD_VERSION.into(),
            rows: 0,
            cols: 0,
            cwd: String::new(),
        },
    )
    .await
    {
        return refused(e.to_string());
    }
    let prompt = loop {
        match proto::read_msg::<_, ServerMsg>(&mut mux).await {
            Ok(ServerMsg::Layout { agents, .. }) => {
                break agents
                    .into_iter()
                    .find(|a| a.pane_id == Some(pane))
                    .and_then(|a| a.answerable);
            }
            Ok(ServerMsg::Bye { reason }) | Ok(ServerMsg::Err { msg: reason, .. }) => {
                return refused(reason)
            }
            Ok(_) => (),
            Err(e) => return refused(e.to_string()),
        }
    };
    let Some(prompt) = prompt.filter(|p| p.fingerprint == fingerprint) else {
        return refused("prompt changed or unavailable".into());
    };
    let Some(pick) = prompt.options.iter().find(|o| o.idx == option.to_string()) else {
        return refused("invalid option number".into());
    };
    let Ok(region_lines) = u16::try_from(prompt.region_lines) else {
        return refused("prompt region too large".into());
    };
    if let Err(e) = proto::write_msg(&mut mux, &ClientMsg::Link(link)).await {
        return refused(e.to_string());
    }
    if proto::write_msg(
        &mut mux,
        &ClientMsg::PaneAnswer {
            pane,
            fingerprint,
            region_lines,
            keystroke: pick.keystroke.clone(),
        },
    )
    .await
    .is_err()
    {
        return ActReply::Unknown;
    }
    loop {
        match proto::read_msg::<_, ServerMsg>(&mut mux).await {
            Ok(ServerMsg::Notice { text }) if text == "answer sent" => {
                return ActReply::Done {
                    receipt: ActReceipt::Answered(format!("pane {pane}")),
                }
            }
            Ok(ServerMsg::Notice { text })
                if matches!(
                    text.as_str(),
                    "pane closed - answer not sent"
                        | "prompt changed - focus to answer"
                        | "driven by relay - focus to answer"
                ) || text.starts_with("answer not sent: ") =>
            {
                return refused(text)
            }
            Ok(ServerMsg::Err { .. }) => return ActReply::Unknown,
            Ok(ServerMsg::Bye { .. }) | Err(_) => return ActReply::Unknown,
            Ok(_) => (),
        }
    }
}
