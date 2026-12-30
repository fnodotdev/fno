//! The gateway's machine-wide reads: the daemon's four fleet methods and
//! the HQ model. Both answer one frame per frame the device sends.

use std::sync::Arc;

use fno_agent::paths::AgentsHome;
use fno_agent::remote::channel::Channel;
use fno_agent::remote::door::{self, SESSION_IDLE};
use fno_agent::remote::pairing::Transport;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::timeout;

use super::gateway::{Pass, Shared};
use super::gateway_bridge::End;
use crate::web_hq::HqCache;

/// The next request, once the device's right to ask is re-read.
async fn next<S>(ch: &mut Channel<S>, home: &AgentsHome, pass: &Pass) -> Result<Vec<u8>, End>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let body = match timeout(SESSION_IDLE, ch.recv()).await {
        Err(_) => return Err(End::Idle),
        Ok(body) => body?,
    };
    pass.check(home).map_err(End::Lost)?;
    Ok(body)
}

/// Fleet reads. The door answers, so its allow list is the only one.
pub(super) async fn daemon<S>(ch: &mut Channel<S>, home: &AgentsHome, pass: &Pass) -> End
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let body = match next(ch, home, pass).await {
            Ok(body) => body,
            Err(end) => return end,
        };
        let resp = door::answer_for(home, Transport::Gateway, &pass.device.id, &body).await;
        let bytes = serde_json::to_vec(&resp).expect("a response serializes");
        if let Err(e) = ch.send(&bytes).await {
            return e.into();
        }
    }
}

/// HQ reads: any frame asks for the model.
pub(super) async fn hq<S>(ch: &mut Channel<S>, shared: &Shared, pass: &Pass) -> End
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        if let Err(end) = next(ch, &shared.home, pass).await {
            return end;
        }
        let model = shared.hq.model().await;
        let bytes = serde_json::to_vec(&model).expect("the HQ model serializes");
        if let Err(e) = ch.send(&bytes).await {
            return e.into();
        }
    }
}

/// The HQ model, read by the same builders as the web bridge's
/// `/hq/model.json` and kept the same way: the first read waits, later ones
/// answer from the cache while one refresh runs behind them.
#[derive(Default, Clone)]
pub(super) struct HqReads(Arc<HqCache>);

impl HqReads {
    pub(super) async fn model(&self) -> Value {
        self.0.first.get_or_init(|| refresh(self.0.clone())).await;
        if self.0.claim_refresh().await {
            tokio::spawn(refresh(self.0.clone()));
        }
        let mut model = self.0.model().await;
        if let Some(fields) = model.as_object_mut() {
            fields.insert("writable".into(), Value::Bool(false));
        }
        model
    }
}

async fn refresh(cache: Arc<HqCache>) {
    // No layout reaches the gateway, so it has no live roster: a question
    // card carries no pane link.
    let graph = crate::backlog_view::graph_path();
    let (mut inputs, fleet, questions, mine, requests) = tokio::join!(
        crate::backlog_model::gather(&graph, Vec::new()),
        crate::client::org_seats::read_fleet(),
        crate::needs_overlay::questions_now(),
        crate::needs_overlay::mine_now(),
        crate::requests_model::gather()
    );
    if inputs.rows_error.is_none() {
        crate::backlog_model::read_search_sources(&mut inputs, false);
    }
    let measured_at = chrono::Utc::now().timestamp().max(0) as u64;
    let mut board = cache.board().await;
    board.record(fleet, questions, mine, &inputs, measured_at, &[]);
    board.record_requests(requests);
}
