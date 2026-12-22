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
    let target = match target_of(&req.act, device.scopes.contains(&Scope::All)).await {
        Ok(target) => target,
        Err(reason) => return refused(reason),
    };
    let Some(device) = pairing::live_device(home, id, pairing::now_unix()) else {
        return refused("device revoked");
    };
    if let Err(e) = grant::decide(&device, cap, &target) {
        return refused(e);
    }
    match ledger::begin(home, id, &req.id, &req.act, pairing::now_unix()) {
        Ok(Begin::Replay(reply)) => return reply,
        Ok(Begin::Run) => (),
        Err(e) => return refused(e),
    }
    let reply = run_door(id, &req.act).await;
    let saved = ledger::finish(home, id, &req.id, &req.act, &reply, pairing::now_unix());
    if let Err(e) = saved {
        eprintln!("fno gateway: act receipt persistence: {e}");
        ActReply::Unknown
    } else {
        reply
    }
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
async fn execute(home: &AgentsHome, device: &str, req: ActRequest) -> ActReply {
    let (cap, target) = match &req.act {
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
            ActReply::Refused { .. } => entry.refused("act refused"),
            ActReply::Unknown => entry.refused("outcome unknown"),
            _ => entry,
        },
    );
    reply
}

async fn target_of(act: &GatewayAct, all: bool) -> Result<Target, &'static str> {
    let target = match act {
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
        GatewayAct::Answer { item, .. } => {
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
