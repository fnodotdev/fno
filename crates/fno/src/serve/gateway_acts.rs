//! Device writes share the existing mail and question doors.
use super::{
    gateway_bridge::End,
    mail_door::{self, MailVerdict},
};
use crate::proto::{
    chat_event::SessionKey,
    session_link::{ActReceipt, ActReply, ActRequest, GatewayAct},
};
use fno_agent::paths::AgentsHome;
use fno_agent::remote::{
    audit::{self, Entry},
    channel::Channel,
    grant::{self, Capability, Scope, Target},
    ledger::{self, Begin},
    pairing::{self, Transport},
};
use tokio::io::{AsyncRead, AsyncWrite};

pub(super) async fn run<S: AsyncRead + AsyncWrite + Unpin>(
    ch: &mut Channel<S>,
    home: &AgentsHome,
    device: &str,
) -> End {
    loop {
        let body = {
            let receive = ch.recv();
            tokio::pin!(receive);
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tokio::select! {
                    body = &mut receive => break match body { Ok(b) => b, Err(e) => return End::from(e) },
                    _ = tick.tick() => if pairing::live_device(home, device, pairing::now_unix()).is_none() { return End::DeviceLeft; }
                }
            }
        };
        let reply = match serde_json::from_slice::<ActRequest>(&body) {
            Ok(req) => execute(home, device, req).await,
            Err(_) => {
                audit::record(
                    home,
                    &Entry::new(Transport::Gateway, "act")
                        .device(device)
                        .refused("invalid act request"),
                );
                refused("invalid act request")
            }
        };
        match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            ch.send(&serde_json::to_vec(&reply).expect("act reply serializes")),
        )
        .await
        {
            Ok(Ok(())) => (),
            Ok(Err(e)) => return End::from(e),
            Err(_) => return End::Stalled,
        }
    }
}
fn refused(reason: impl ToString) -> ActReply {
    ActReply::Refused {
        reason: reason.to_string(),
    }
}
async fn apply(home: &AgentsHome, id: &str, req: ActRequest) -> ActReply {
    let Some(device) = pairing::live_device(home, id, pairing::now_unix()) else {
        return refused("device revoked");
    };
    if !valid_id(&req.id) {
        return refused("invalid request id");
    }
    let cap = match &req.act {
        GatewayAct::Launch(req) => {
            if !valid_id(&req.harness) || req.message.len() > 16000 {
                return refused("invalid launch harness or message length");
            }
            if req.model.as_deref().is_some_and(|pin| !valid_pin(pin))
                || req.effort.as_deref().is_some_and(|pin| !valid_pin(pin))
            {
                return refused("invalid launch model or effort");
            }
            Capability::Launch
        }
        GatewayAct::Stop { harness, session } => {
            if !valid_id(harness) || !valid_id(session) {
                return refused("invalid stop target");
            }
            Capability::Launch
        }
        GatewayAct::PaneAnswer { session, .. } => {
            if !valid_id(session) {
                return refused("invalid mux session");
            }
            Capability::Approve
        }
        GatewayAct::Approve { item, .. } => {
            if !valid_id(item) {
                return refused("invalid question id");
            }
            Capability::Approve
        }
        GatewayAct::Message {
            harness,
            session,
            text,
        } => {
            if !valid_id(harness) || !valid_id(session) || text.chars().count() > 400 {
                return refused("invalid message target or length");
            }
            Capability::Message
        }
        GatewayAct::Answer { item, .. } => {
            if !valid_id(item) {
                return refused("invalid question id");
            }
            Capability::Answer
        }
    };
    if !device.capabilities.contains(&cap) {
        return refused(format!("missing capability {cap}"));
    }
    match ledger::replay(home, id, &req.id, &req.act, pairing::now_unix()) {
        Ok(Some(reply)) => return reply,
        Ok(None) => (),
        Err(e) => return refused(e),
    }
    let mut prepared = req.act.clone();
    if let GatewayAct::Launch(launch) = &mut prepared {
        launch.folder = match std::fs::canonicalize(&launch.folder) {
            Ok(path) if path.is_dir() => path.to_string_lossy().into_owned(),
            _ => return refused("launch folder unavailable"),
        };
    }
    let target = match target_of(&prepared, device.scopes.contains(&Scope::All)).await {
        Ok(target) => target,
        Err(reason) => return refused(reason),
    };
    let Some(mut device) = pairing::live_device(home, id, pairing::now_unix()) else {
        return refused("device revoked");
    };
    if matches!(prepared, GatewayAct::Launch(_) | GatewayAct::Stop { .. }) {
        device.scopes.retain_mut(|scope| {
            if let Scope::Folder(folder) = scope {
                match std::fs::canonicalize(&*folder) {
                    Ok(path) => *folder = path.to_string_lossy().into_owned(),
                    Err(_) => return false,
                }
            }
            true
        });
    }
    if let Err(e) = grant::decide(&device, cap, &target) {
        return refused(e);
    }
    match ledger::begin(home, id, &req.id, &req.act, pairing::now_unix()) {
        Ok(Begin::Replay(reply)) => return reply,
        Ok(Begin::Run) => (),
        Err(e) => return refused(e),
    }
    let reply = run_door(id, &prepared).await;
    let saved = ledger::finish(home, id, &req.id, &req.act, &reply, pairing::now_unix());
    if let Err(e) = saved {
        eprintln!("fno gateway: act receipt persistence: {e}");
        ActReply::Unknown
    } else {
        reply
    }
}

fn valid_id(id: &str) -> bool {
    !id.starts_with('-')
        && (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
fn valid_pin(pin: &str) -> bool {
    (1..=128).contains(&pin.len())
        && !pin.starts_with('-')
        && !pin.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}
async fn execute(home: &AgentsHome, device: &str, req: ActRequest) -> ActReply {
    let (cap, target) = match &req.act {
        GatewayAct::Launch(launch) => (Capability::Launch, format!("folder:{}", launch.folder)),
        GatewayAct::Stop { harness, session } => {
            (Capability::Launch, format!("{harness}/{session}"))
        }
        GatewayAct::PaneAnswer { session, pane, .. } => {
            (Capability::Approve, format!("{session}/pane:{pane}"))
        }
        GatewayAct::Approve { item, .. } => (Capability::Approve, item.clone()),
        GatewayAct::Message {
            harness, session, ..
        } => (
            Capability::Message,
            if valid_id(harness) && valid_id(session) {
                format!("{harness}/{session}")
            } else {
                "invalid".into()
            },
        ),
        GatewayAct::Answer { item, .. } => (
            Capability::Answer,
            if valid_id(item) {
                item.clone()
            } else {
                "invalid".into()
            },
        ),
    };
    let reply = apply(home, device, req).await;
    let entry = Entry::new(Transport::Gateway, "act")
        .device(device)
        .needs(cap)
        .target(target);
    audit::record(
        home,
        &match &reply {
            ActReply::Refused { reason }
                if reason == "remote thread approval only permits deny" =>
            {
                entry.refused(reason)
            }
            ActReply::Refused { .. } => entry.refused("act refused"),
            ActReply::Unknown => entry.refused("outcome unknown"),
            _ => entry,
        },
    );
    reply
}

async fn target_of(act: &GatewayAct, all: bool) -> Result<Target, &'static str> {
    let target = match act {
        GatewayAct::Launch(req) => {
            let folder = std::path::PathBuf::from(&req.folder);
            if !folder.is_dir() {
                return Err("launch folder is not a directory");
            }
            let folder = folder.to_string_lossy().into_owned();
            let project = crate::server::agent_rows_apply::resolve_project(&folder);
            return Ok(Target::Chat {
                key: "launch".into(),
                place: Some(fno_agent::remote::grant::Place {
                    project_root: project.root,
                    project_id: project.id,
                    folder,
                    session: None,
                }),
            });
        }
        GatewayAct::Stop { harness, session } => {
            let mut place = super::gateway::place_of(SessionKey {
                harness: harness.clone(),
                session_id: session.clone(),
                subagent: None,
            })
            .await;
            if let Some(place) = &mut place {
                place.folder = std::fs::canonicalize(&place.folder)
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            if place.is_none() {
                return Err("stop target unavailable");
            }
            (
                Capability::Launch,
                Target::Chat {
                    key: format!("{harness}/{session}"),
                    place,
                },
            )
        }
        GatewayAct::PaneAnswer { session, .. } => {
            (Capability::Approve, Target::MuxSession(session.clone()))
        }
        GatewayAct::Message {
            harness, session, ..
        } => (
            Capability::Message,
            Target::Chat {
                key: format!("{harness}/{session}"),
                place: if all {
                    None
                } else {
                    super::gateway::place_of(SessionKey {
                        harness: harness.clone(),
                        session_id: session.clone(),
                        subagent: None,
                    })
                    .await
                },
            },
        ),
        GatewayAct::Answer { item, .. } | GatewayAct::Approve { item, .. } => {
            if all {
                return Ok(Target::Chat {
                    key: item.clone(),
                    place: None,
                });
            }
            let fold = match crate::needs_overlay::questions_now().await {
                Ok(f) => f,
                Err(_) => return Err("question store unavailable"),
            };
            let question = fold.items.iter().find(|q| q.id == *item);
            let place = if let Some(asker) = question.and_then(|q| q.asker.as_ref()) {
                match (&asker.harness, &asker.session_id) {
                    (Some(h), Some(s)) => {
                        super::gateway::place_of(SessionKey {
                            harness: h.clone(),
                            session_id: s.clone(),
                            subagent: None,
                        })
                        .await
                    }
                    _ => None,
                }
            } else {
                None
            };
            (
                Capability::Answer,
                Target::Chat {
                    key: item.clone(),
                    place,
                },
            )
        }
    };
    Ok(target.1)
}

async fn run_door(id: &str, act: &GatewayAct) -> ActReply {
    match act {
        GatewayAct::Launch(remote) => {
            let req = crate::proto::agent_launch::AgentLaunchRequest {
                request_id: 0,
                revision: 0,
                cwd: remote.folder.clone(),
                harness: remote.harness.clone(),
                host: None,
                substrate: "thread".into(),
                model: remote.model.clone(),
                provider: None,
                route: None,
                model_names_harness: false,
                effort: remote.effort.clone(),
                permission_mode: None,
                placement: None,
                portal: None,
                split: None,
                open_as: None,
                node: None,
                message: remote.message.clone(),
                extra_flags: Vec::new(),
                worktree: remote.worktree,
                branch: None,
                force: false,
            };
            match crate::server::agent_launch::launch_attempt(req, "").await {
                crate::proto::agent_launch::LaunchState::Launched { name, .. } => ActReply::Done {
                    receipt: ActReceipt::Launched(name),
                },
                crate::proto::agent_launch::LaunchState::Refused { reason } => refused(reason),
                _ => ActReply::Unknown,
            }
        }
        GatewayAct::Stop { session, .. } => {
            crate::server::agent_actions::stop_remote(session).await
        }
        GatewayAct::PaneAnswer {
            session,
            pane,
            fingerprint,
            option,
        } => super::gateway_terminal::answer(session, *pane, *fingerprint, *option, id).await,
        GatewayAct::Approve { item, option } => deny_thread(item, *option).await,
        GatewayAct::Message { session, text, .. } => {
            match mail_door::send(session, &format!("device-{id}"), text).await {
                MailVerdict::Sent(r) => ActReply::Done {
                    receipt: ActReceipt::Delivered(r),
                },
                MailVerdict::Queued(r) => ActReply::Done {
                    receipt: ActReceipt::Queued(r),
                },
                MailVerdict::Refused(r) => refused(r),
                MailVerdict::Unknown => ActReply::Unknown,
            }
        }
        GatewayAct::Answer { item, option } => {
            crate::needs_overlay::answer_remote(item, *option, id).await
        }
    }
}

async fn deny_thread(item: &str, option: u32) -> ActReply {
    let fold = match crate::needs_overlay::questions_now().await {
        Ok(fold) => fold,
        Err(_) => return refused("question store unavailable"),
    };
    let Some(question) = fold
        .items
        .iter()
        .find(|q| q.id == item && q.state == "open")
    else {
        return refused("permission ask unavailable");
    };
    if !question
        .subject
        .as_deref()
        .is_some_and(|subject| subject.contains(" permission ask "))
        || !question
            .options
            .iter()
            .any(|o| o.n == option && o.text == "deny")
    {
        return refused("remote thread approval only permits deny");
    }
    let Some(row) = question
        .asker
        .as_ref()
        .and_then(|a| a.session_id.as_deref())
    else {
        return refused("permission ask has no worker");
    };
    if !valid_id(row) {
        return refused("invalid permission worker");
    }
    crate::needs_overlay::deny_remote(row).await
}
