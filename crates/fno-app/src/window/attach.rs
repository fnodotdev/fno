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
        if root.watching_host().is_some() {
            root.dial_target(cx);
            return;
        }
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
    pub(crate) fn start_mux(&mut self, cx: &mut Context<Self>) {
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

    pub(crate) fn send(&mut self, msg: ClientMsg) {
        if self.watching_host().is_some()
            && !matches!(msg, ClientMsg::Observe(_) | ClientMsg::Detach)
        {
            if !matches!(msg, ClientMsg::Resize { .. } | ClientMsg::PaneInset { .. }) {
                self.notice = Some(WATCHING.into());
            }
            return;
        }
        if let Some(link) = &self.link {
            if let Err(e) = link.send(&msg) {
                self.closed = Some(e.to_string());
                self.link = None;
            }
        }
    }
}

/// The one sentence a remote window says when it refuses input.
pub(super) const WATCHING: &str = "This window only watches the remote host.";

/// Why a watching window stops redialing a host another window removed.
pub(crate) fn removed_elsewhere(host: &str) -> String {
    format!("{host} was removed from this Mac.")
}

/// What a refused click says: the action by name where it has one.
pub(crate) fn refusal(action: &Action, host: &str) -> String {
    let name = match action {
        Action::Show(MainView::Orchestration) | Action::Hq(_) => "HQ",
        Action::Show(MainView::Inbox) => "Inbox",
        Action::Show(MainView::Mods) => "Mods",
        Action::Show(MainView::Diff) | Action::OpenDiff => "The diff",
        Action::OpenLaunch(_) | Action::NewWorker(_) | Action::SubmitLaunch => "Starting a worker",
        Action::NewShell(_) | Action::NewTabIn(_) => "Opening a shell",
        Action::NewWorkspace
        | Action::OpenWorkspaceMenu(_)
        | Action::OpenAddMenu(_)
        | Action::RenameWorkspace(_)
        | Action::MoveWorkspace(_, _)
        | Action::RemoveWorkspace(_)
        | Action::ConfirmCloseWorkspace(_)
        | Action::KeepWorkspace => "Changing workspaces",
        Action::OpenAnswer(_)
        | Action::CloseAnswer
        | Action::PickAnswer(_)
        | Action::SubmitAnswer
        | Action::PickChoice(_)
        | Action::AnswerChoice => "Answering",
        Action::SendChat => "Sending a message",
        Action::AttachChat | Action::RemoveChatFile(_) | Action::RemoveChatImage => {
            "Attaching files"
        }
        Action::Mail(_) => "Mailing a lead",
        Action::CommentLine(_, _, _) | Action::SendFeedback => "Commenting on a diff",
        Action::RestartForUpdate => "Restarting to update",
        _ => return format!("This window only watches {host}."),
    };
    format!("{name} is not available: this window only watches {host}.")
}

pub(super) fn remote_action_allowed(action: &Action) -> bool {
    match action {
        Action::Notice(_)
        | Action::Show(MainView::Chat | MainView::Terminal)
        | Action::CycleGrouping
        | Action::FocusMachine(_)
        | Action::CloseWorkspaceMenu
        | Action::ToggleWorkspace(_)
        | Action::ToggleElsewhere
        | Action::ToggleKeySheet
        | Action::ToggleChat(_)
        | Action::OpenSheet(_)
        | Action::CloseSheet
        | Action::Copy(_)
        | Action::Reconnect
        | Action::DismissUpdate => true,
        Action::Send(_)
        | Action::OpenAnswer(_)
        | Action::CloseAnswer
        | Action::PickAnswer(_)
        | Action::SubmitAnswer
        | Action::Show(_)
        | Action::NewWorkspace
        | Action::OpenWorkspaceMenu(_)
        | Action::OpenAddMenu(_)
        | Action::NewTabIn(_)
        | Action::RenameWorkspace(_)
        | Action::MoveWorkspace(_, _)
        | Action::RemoveWorkspace(_)
        | Action::ConfirmCloseWorkspace(_)
        | Action::KeepWorkspace
        | Action::NewWorker(_)
        | Action::NewShell(_)
        | Action::AttachChat
        | Action::RemoveChatFile(_)
        | Action::RemoveChatImage
        | Action::SendChat
        | Action::PickChoice(_)
        | Action::AnswerChoice
        | Action::SubmitLaunch
        | Action::Mail(_)
        | Action::OpenLaunch(_)
        | Action::RestartForUpdate
        | Action::OpenDiff
        | Action::CommentLine(_, _, _)
        | Action::SendFeedback
        | Action::Hq(_) => false,
    }
}

impl Root {
    pub(crate) fn refuse_remote_action(&mut self, cx: &mut Context<Self>) -> bool {
        if self.watching_host().is_some() {
            self.say(WATCHING.into(), cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn watching_host(&self) -> Option<&str> {
        self.target.remote_name()
    }

    /// The window stopped because its host was removed, not because the
    /// link dropped: there is nothing to reconnect to.
    pub(crate) fn host_removed(&self) -> bool {
        self.watching_host()
            .is_some_and(|host| self.closed.as_deref() == Some(removed_elsewhere(host).as_str()))
    }

    pub(crate) fn use_this_mac(&mut self, cx: &mut Context<Self>) {
        let local = crate::link::Target::Local {
            session: "default".into(),
        };
        self.switch_target(local, cx);
    }

    pub(crate) fn switch_target(&mut self, target: crate::link::Target, cx: &mut Context<Self>) {
        self.target_generation += 1;
        self.retry_attempt = 0;
        self._retry = None;
        self._reader = None;
        self._chat = None;
        self.chat = Chat::default();
        self.rename = None;
        self.question_toast = None;
        self._question_toast = None;
        if let Some(link) = self.link.take() {
            link.close();
        }
        self.layout = Layout::default();
        self.frames.clear();
        self.panes.clear();
        self.pinned = None;
        self.diff = None;
        self._diff = None;
        self._right = None;
        self.right = right_pane::Panel::default();
        self.offer = None;
        self.target = target;
        self.session = self.target.session().to_owned();
        if self.watching_host().is_some() {
            self._hq = None;
            self.poller = None;
            self._plugins = None;
            self.board = Board::default();
            self.main = MainView::Chat;
            self.hq.shown(self.main);
            self.launch.open = false;
            self.theme_cwd = PathBuf::from("/");
            self.palette = Palette::from_theme(&fno::theme::Theme::default_for(self.light));
        } else {
            self.start_board_poll(cx);
            self.start_plugins(cx);
            self._right = Some(right_pane::start(cx));
        }
        record_ui_state(self, cx);
        self.dial_target(cx);
    }

    fn dial_target(&mut self, cx: &mut Context<Self>) {
        let target = self.target.clone();
        let generation = self.target_generation;
        let sent_size = self.sent_size;
        self.closed = Some("Connecting…".into());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Link::connect_target(&target, sent_size.0, sent_size.1) })
                .await;
            this.update(cx, |root, cx| {
                root.adopt_target_link(generation, result, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn adopt_target_link(
        &mut self,
        generation: u64,
        result: Result<(Link, tokio::sync::mpsc::UnboundedReceiver<Event>), crate::link::LinkError>,
        cx: &mut Context<Self>,
    ) {
        if self.target_generation != generation {
            if let Ok((link, _)) = result {
                link.close();
            }
            return;
        }
        match result {
            Ok((link, rx)) => {
                if let Some(old) = self.link.replace(link) {
                    old.close();
                }
                self.closed = None;
                self._retry = None;
                if self.watching_host().is_none() {
                    self.send(ClientMsg::PaneInset {
                        rows: mouse::INSET.0,
                        cols: mouse::INSET.1,
                    });
                }
                self.retry_attempt = 0;
                self.spawn_reader(Vec::new(), rx, cx);
                if self.watching_host().is_some() && self.chat.key.is_some() {
                    self.open_chat(cx);
                }
            }
            Err(error) => {
                self._retry = None;
                self.closed = Some(error.to_string());
                if self.watching_host().is_none() && crate::first_run::offers_start(&error) {
                    self.offer = Some(crate::first_run::Offer::Ask);
                } else if error.retryable() {
                    self.retry_target(cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn retry_target(&mut self, cx: &mut Context<Self>) {
        let delay = retry_delay(self.retry_attempt);
        self.retry_attempt += 1;
        let generation = self.target_generation;
        self._retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |root, cx| {
                if root.target_generation != generation {
                    return;
                }
                // Another window can remove the host: never redial with its old key.
                let gone = root.watching_host().filter(|name| {
                    crate::hosts::host_store()
                        .load()
                        .is_ok_and(|saved| !saved.iter().any(|h| h.name == *name))
                });
                if let Some(said) = gone.map(removed_elsewhere) {
                    root.closed = Some(said);
                    root._retry = None;
                    cx.notify();
                    return;
                }
                root.dial_target(cx);
            })
            .ok();
        }));
    }
}

pub(super) fn retry_delay(attempt: usize) -> Duration {
    Duration::from_secs([1, 2, 4, 8, 15, 30].get(attempt).copied().unwrap_or(30))
}
