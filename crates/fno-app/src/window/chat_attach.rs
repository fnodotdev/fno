use super::*;

impl Root {
    pub(super) fn open_chat_async(&mut self, cx: &mut Context<Self>) {
        self._chat = None;
        self.chat.stream = None;
        self.chat.closed = None;
        self.chat.opened_at = Instant::now();
        let Some(key) = self.chat.key.clone() else {
            return;
        };
        let generation = self.target_generation;
        let target = self.target.clone();
        let from_seq = self.chat.conv.events;
        self._chat = Some(cx.spawn(async move |this, cx| {
            let wanted = key.clone();
            let result = cx
                .background_executor()
                .spawn(async move { chat::open_target(&target, key, from_seq) })
                .await;
            let mut rx = None;
            let adopted = this
                .update(cx, |root, cx| {
                    if root.target_generation != generation
                        || root.chat.key.as_ref() != Some(&wanted)
                    {
                        return false;
                    }
                    match result {
                        Ok((stream, events)) => {
                            root.chat.stream = Some(stream);
                            rx = Some(events);
                        }
                        Err(e) => root.chat.closed = Some(chat::Closed::Failed(e.to_string())),
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !adopted {
                return;
            }
            let Some(mut rx) = rx else {
                return;
            };
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let live = this
                    .update(cx, |root, cx| {
                        if root.target_generation != generation
                            || root.chat.key.as_ref() != Some(&wanted)
                        {
                            return false;
                        }
                        root.on_chat(batch, cx);
                        true
                    })
                    .unwrap_or(false);
                if !live {
                    break;
                }
            }
        }));
        self._chat_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(chat::EMPTY_AFTER).await;
            let _ = this.update(cx, |root, cx| {
                if root.target_generation == generation {
                    cx.notify();
                }
            });
        }));
    }
}
