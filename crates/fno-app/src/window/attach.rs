use super::*;

impl Root {
    /// Connect the root to its session: a prewarmed link adopts the
    /// stream the shot world already drained; otherwise the root
    /// connects fresh, and a refusal lands in the notice, not a panic.
    pub(super) fn attach_link(
        root: &mut Root,
        session: &str,
        sent_size: (u16, u16),
        prewarmed: Option<crate::link::WarmedLink>,
        cx: &mut Context<Self>,
    ) {
        match prewarmed {
            Some(warm) => {
                root.link = Some(warm.link);
                root.send(ClientMsg::PaneInset {
                    rows: mouse::INSET.0,
                    cols: mouse::INSET.1,
                });
                root.spawn_reader(warm.early, warm.rest, cx);
            }
            None => match Link::connect(session, sent_size.0, sent_size.1) {
                Ok((link, rx)) => {
                    root.link = Some(link);
                    root.send(ClientMsg::PaneInset {
                        rows: mouse::INSET.0,
                        cols: mouse::INSET.1,
                    });
                    root.spawn_reader(Vec::new(), rx, cx);
                }
                Err(e) => {
                    if crate::first_run::offers_start(&e) {
                        root.offer = Some(crate::first_run::Offer::Ask);
                    } else {
                        root.closed = Some(e.to_string());
                    }
                }
            },
        }
    }

    /// The main pane while no server answers: the offer card.
    pub(super) fn offer_view(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let offer = self.offer.unwrap_or(crate::first_run::Offer::Ask);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(crate::first_run::offer_card(self, offer, cx))
            .into_any_element()
    }

    /// The offer's answer: spawn the server off the UI thread, then attach
    /// as a fresh launch would. A refusal lands in the closed notice and
    /// the card asks again.
    pub(super) fn start_mux(&mut self, cx: &mut Context<Self>) {
        if self.offer != Some(crate::first_run::Offer::Ask) {
            return;
        }
        self.offer = Some(crate::first_run::Offer::Starting);
        cx.notify();
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let started = {
                let session = session.clone();
                cx.background_executor()
                    .spawn(async move { fno::app_api::start_server(&session) })
                    .await
            };
            this.update(cx, |root, cx| {
                match started {
                    Ok(()) => {
                        root.offer = None;
                        let sent = root.sent_size;
                        Self::attach_link(root, &session, sent, None, cx);
                    }
                    Err(e) => {
                        root.offer = Some(crate::first_run::Offer::Ask);
                        root.closed = Some(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Adopt the link's event stream: apply the pre-drained events first,
    /// then spawn the reader task over the live receiver. One body for
    /// the cold path and the shot's warmed path, so the two cannot drift.
    pub(super) fn spawn_reader(
        &mut self,
        early: Vec<Event>,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>,
        cx: &mut Context<Self>,
    ) {
        if !early.is_empty() {
            self.apply(early, cx);
        }
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                if this.update(cx, |root, cx| root.apply(batch, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn send(&mut self, msg: ClientMsg) {
        if let Some(link) = &self.link {
            if let Err(e) = link.send(&msg) {
                self.closed = Some(e.to_string());
                self.link = None;
            }
        }
    }
}
