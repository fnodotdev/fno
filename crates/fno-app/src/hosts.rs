//! The connect-a-host step: the left footer's host button opens it.
//! The fleet's hosts pick through, and the join line a new machine runs.
//! The connect work itself runs in the mux; this step is the app's own
//! door to it.

use gpui::{div, prelude::*, px, rgb, rgba, Context, Div, FontWeight, SharedString, Stateful};

use fno::app_api::gateway_dial::PairedHost;

use super::app_state::GroupBy;
use super::keys::Key;
use super::palette::Palette;
use super::ui::{self, Role};
use super::window::{Root, ShowHosts};

/// The step's state while it shows: the line under the join command.
pub(super) struct HostsState {
    pub note: Option<String>,
    pub code: Option<String>,
    pub field: ui::LineField,
    pub generation: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub pairing: bool,
    /// The paired hosts as last read; the step repaints without the file.
    pub saved: Vec<PairedHost>,
    /// Why the last read of the saved hosts failed.
    pub unread: Option<String>,
    /// The host whose removal waits for its confirm.
    pub removing: Option<String>,
}

pub(super) fn removed_note(name: &str) -> String {
    format!("Removed {name} and its device key.")
}

impl HostsState {
    fn read_saved(&mut self) {
        match host_store().load() {
            Ok(hosts) => (self.saved, self.unread) = (hosts, None),
            Err(e) => (self.saved, self.unread) = (Vec::new(), Some(e.to_string())),
        }
    }
}

/// The join line a new machine runs: point its store at the fleet's
/// shared primary, then serve. None when this machine names no primary,
/// so the recipe names the missing key instead.
fn join_line(config: Option<&serde_json::Value>) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct JoinCfg {
        store: Option<StoreCfg>,
    }
    #[derive(serde::Deserialize)]
    struct StoreCfg {
        remote_url: Option<String>,
    }
    let parsed: JoinCfg = serde_json::from_value(config?.clone()).ok()?;
    let url = parsed.store?.remote_url.filter(|u| !u.trim().is_empty())?;
    Some(format!(
        "fno config set store.remote_url {url} && fno mux serve"
    ))
}

/// The step: the fleet's hosts and the join recipe, over a dim backdrop.
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let Some(state) = root.hosts.as_ref() else {
        return div();
    };
    let panel = div()
        .id("hosts-panel")
        .flex()
        .flex_col()
        .w(px(560.0))
        .px_4()
        .py_3()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.panel))
        .font_family(ui::MONO)
        .text_size(px(ui::BODY))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(body(root, state, cx))
        .child(
            ui::role(div(), Role::Hint, &p)
                .pt(px(10.0))
                .child("Click a host to bring its seats forward · Esc to close"),
        );

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x0000_0066))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|root, _, _, cx| root.close_hosts(cx)),
        )
        .child(panel)
}

/// The step's middle: the title, the fleet's hosts, the join recipe.
fn body(root: &Root, state: &HostsState, cx: &mut Context<Root>) -> Div {
    let p = root.palette;
    let mut panel = div().flex().flex_col().min_h_0();
    panel = panel.child(
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Connect a host"),
            )
            .child(ui::kbd("esc", &p)),
    );
    panel = panel.child(ui::role(div(), Role::Label, &p).pt_3().child("Targets"));
    panel = panel.child(
        ui::clickable(
            div().id("this-mac").py_2().child(ui::text(
                if root.watching_host().is_none() {
                    "✓ This Mac"
                } else {
                    "  This Mac"
                },
                Role::Name,
                &p,
            )),
            &p,
        )
        .on_click(cx.listener(|root, _, _, cx| {
            root.close_hosts(cx);
            root.switch_target(
                crate::link::Target::Local {
                    session: "default".into(),
                },
                cx,
            );
        })),
    );
    for host in &state.saved {
        panel = panel.child(if state.removing.as_deref() == Some(host.name.as_str()) {
            remove_confirm(&host.name, &p, cx)
        } else {
            paired_row(root, host, &p, cx)
        });
    }
    if let Some(why) = &state.unread {
        panel = panel.child(ui::text(why.clone(), Role::Hint, &p));
    }
    panel = panel.child(
        ui::role(div(), Role::Label, &p)
            .pt_3()
            .child("Watch another Mac"),
    );
    panel = panel.child(pairing_step(state, &p));
    if let Some(note) = &state.note {
        panel = panel.child(ui::text(note.clone(), Role::Hint, &p));
    }
    fleet_and_join(panel, root, &p, cx)
}

/// One paired host: the row watches it, its button asks to remove it.
fn paired_row(root: &Root, host: &PairedHost, p: &Palette, cx: &mut Context<Root>) -> Div {
    let picked = host.clone();
    let name = host.name.clone();
    let mark = if root.watching_host() == Some(host.name.as_str()) {
        "✓"
    } else {
        " "
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            ui::clickable(
                div()
                    .id(SharedString::from(format!("paired-{}", host.name)))
                    .flex_1()
                    .min_w_0()
                    .py_2()
                    .child(ui::text(
                        format!("{mark} {} · paired", host.name),
                        Role::Name,
                        p,
                    )),
                p,
            )
            .on_click(cx.listener(move |root, _, _, cx| {
                root.close_hosts(cx);
                root.switch_target(
                    crate::link::Target::Remote {
                        session: picked.session.clone(),
                        host: picked.clone(),
                    },
                    cx,
                );
            })),
        )
        .child(
            ui::button(
                SharedString::from(format!("remove-{}", host.name)),
                "Remove",
                ui::Button::Quiet,
                p,
            )
            .on_click(
                cx.listener(move |root, _, _, cx| root.ask_remove_host(Some(name.clone()), cx)),
            ),
        )
}

/// The confirm that takes the row's place.
fn remove_confirm(name: &str, p: &Palette, cx: &mut Context<Root>) -> Div {
    let removed = name.to_string();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .py_2()
        .child(ui::role(div(), Role::Name, p).child(format!("Remove {name}?")))
        .child(ui::role(div(), Role::Hint, p).child(format!(
            "This Mac deletes its device key. {name} still lists this device until you run fno config remote revoke <id> there."
        )))
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    ui::button("remove-host", "Remove host", ui::Button::Primary, p).on_click(
                        cx.listener(move |root, _, _, cx| root.remove_host(&removed, cx)),
                    ),
                )
                .child(
                    ui::button("keep-host", "Keep", ui::Button::Quiet, p).on_click(
                        cx.listener(|root, _, _, cx| root.ask_remove_host(None, cx)),
                    ),
                ),
        )
}

fn pairing_step(state: &HostsState, p: &Palette) -> Div {
    let out = div().flex().flex_col().py_2();
    if state.pairing {
        return match state.code.as_deref() {
            Some(code) => out
                .child(
                    div()
                        .text_color(rgb(p.fg))
                        .text_size(px(28.0))
                        .child(grouped_code(code)),
                )
                .child(ui::text(
                    "Check that the other Mac shows this code, then answer y there",
                    Role::Hint,
                    p,
                )),
            None => out.child(ui::text("Waiting for the other Mac…", Role::Body, p)),
        };
    }
    out.child(ui::text(
        "Run fno config remote pair on the other Mac, then paste its link and press Enter.",
        Role::Hint,
        p,
    ))
    .child(
        ui::role(div(), Role::Hint, p)
            .py_2()
            .child(if state.field.text().is_empty() {
                "▏Paste pairing link"
            } else {
                "▏Pairing link entered"
            }),
    )
}

fn grouped_code(code: &str) -> String {
    let mut chars = code.chars();
    let first: String = chars.by_ref().take(3).collect();
    format!("{first} {}", chars.collect::<String>())
}

fn fleet_and_join(mut panel: Div, root: &Root, p: &Palette, cx: &mut Context<Root>) -> Div {
    panel = panel.child(ui::role(div(), Role::Label, p).pt(px(8.0)).child("Fleet"));
    let machines = root
        .board
        .fleet()
        .map(|f| f.machines.as_slice())
        .unwrap_or_default();
    if machines.is_empty() {
        panel = panel.child(
            ui::role(div(), Role::Hint, p)
                .pt(px(4.0))
                .child("The fleet has not reported yet."),
        );
    }
    for m in machines {
        let name = m.display_name.clone().unwrap_or_else(|| m.host.clone());
        let seats: usize = m.leads.iter().map(|l| l.seats.len()).sum();
        let fresh = if m.fresh {
            "live".to_string()
        } else {
            format!("seen {} ago", ui::age_secs(m.age_s.max(0) as u64))
        };
        let mark = if m.local { " · this machine" } else { "" };
        panel = panel.child(host_row(
            &name,
            &format!("{seats} seats · {fresh}{mark}"),
            p,
            cx,
        ));
    }
    panel = panel.child(
        ui::role(div(), Role::Label, p)
            .pt(px(12.0))
            .child("Join the shared backlog"),
    );
    let config = crate::global_config_raw();
    match join_line(config.as_ref()) {
        Some(line) => {
            panel = panel.child(
                ui::role(div(), Role::Meta, p)
                    .pt(px(4.0))
                    .child("On the new machine, run:"),
            );
            panel = panel.child(join_row(&line, p, cx));
        }
        None => {
            panel =
                panel.child(ui::role(div(), Role::Meta, p).pt(px(4.0)).child(
                    "This machine names no fleet primary. Set store.remote_url to add hosts.",
                ));
        }
    }
    panel
}

/// One fleet host: the name on the left, its seats and freshness on the
/// right. Clicking it picks the host.
fn host_row(name: &str, meta: &str, p: &Palette, cx: &mut Context<Root>) -> Stateful<Div> {
    let picked = name.to_string();
    let id = SharedString::from(format!("hosts-row-{name}"));
    ui::clickable(
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .child(ui::clamp(name.to_string(), Role::Name, p).flex_1())
            .child(ui::clamp(meta.to_string(), Role::Meta, p)),
        p,
    )
    .on_click(cx.listener(move |root, _, _, cx| root.pick_host(picked.clone(), cx)))
}

/// The join line with its copy button. The line wraps at the panel
/// width; Copy holds the whole line either way.
fn join_row(line: &str, p: &Palette, cx: &mut Context<Root>) -> Div {
    let copied = line.to_string();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .pt(px(4.0))
        .child(ui::role(div().flex_1().min_w_0(), Role::Body, p).child(line.to_string()))
        .child(
            ui::clickable(
                div()
                    .id("hosts-copy")
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .child(ui::text("Copy", Role::Label, p)),
                p,
            )
            .on_click(cx.listener(move |root, _, _, cx| root.copy_join(copied.clone(), cx))),
        )
}

impl Root {
    /// The footer's host button: open the connect-a-host step, or close
    /// it. The connect work itself runs in the mux; this step picks a
    /// known host or names the join line a new machine runs.
    pub(super) fn show_hosts(
        &mut self,
        _: &ShowHosts,
        _: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.hosts.is_some() {
            self.close_hosts(cx);
            return;
        }
        self.open_hosts(cx);
    }

    /// The open half, shared with the shot path: every other overlay
    /// closes, one step shows.
    pub(super) fn open_hosts(&mut self, cx: &mut Context<Self>) {
        fno::ui_usage::click("app", "hosts_open");
        self.sheet = false;
        self.goto = None;
        self.settings = None;
        self.close_hosts(cx);
        let mut state = HostsState {
            note: None,
            code: None,
            field: ui::LineField::new(4096),
            generation: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pairing: false,
            saved: Vec::new(),
            unread: None,
            removing: None,
        };
        state.read_saved();
        self.hosts = Some(state);
        cx.notify();
    }

    fn ask_remove_host(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if let Some(state) = self.hosts.as_mut() {
            state.removing = name;
            state.note = None;
        }
        cx.notify();
    }

    /// Delete the saved host and its key. A window watching it goes back
    /// to This Mac.
    fn remove_host(&mut self, name: &str, cx: &mut Context<Self>) {
        let removed = host_store().remove(name);
        if removed.is_ok() && self.watching_host() == Some(name) {
            self.switch_target(
                crate::link::Target::Local {
                    session: "default".into(),
                },
                cx,
            );
        }
        if let Some(state) = self.hosts.as_mut() {
            state.removing = None;
            state.read_saved();
            state.note = Some(match removed {
                Ok(()) => removed_note(name),
                Err(e) => e.to_string(),
            });
        }
        cx.notify();
    }

    pub(super) fn close_hosts(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.hosts.take() {
            state
                .generation
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        cx.notify();
    }

    /// The connect-a-host step's keys: esc closes it; anything else falls
    /// through to the shortcuts. True consumes the key.
    pub(super) fn hosts_key(&mut self, key: &Key, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.hosts.as_mut() else {
            return false;
        };
        if key.key == "escape" && state.removing.is_some() {
            state.removing = None;
        } else if key.key == "escape" {
            self.close_hosts(cx);
        } else if key.cmd && key.key == "v" && !state.pairing {
            if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                state.field.edit("", Some(text.trim()));
            }
        } else if key.key == "enter" {
            let text = state.field.text().to_string();
            self.pair_host(text, cx);
        } else if !state.pairing {
            state.field.edit(key.key, key.key_char);
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// A picked fleet host: its seats lead the list, grouped by machine.
    pub(super) fn pick_host(&mut self, name: String, cx: &mut Context<Self>) {
        self.hosts = None;
        self.group_by = GroupBy::Machine;
        self.say(format!("Picked {name}; the list groups by machine"), cx);
        cx.notify();
    }

    /// Copy the join line a new machine runs into the clipboard.
    pub(super) fn copy_join(&mut self, line: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(line));
        if let Some(st) = self.hosts.as_mut() {
            st.note = Some("Copied".into());
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_join_line_names_the_primary_and_none_names_nothing() {
        let with = serde_json::json!({"store": {"remote_url": "https://primary.example"}});
        assert_eq!(
            join_line(Some(&with)),
            Some(
                "fno config set store.remote_url https://primary.example && fno mux serve"
                    .to_string()
            )
        );
        let bare = serde_json::json!({"store": {}});
        assert_eq!(join_line(Some(&bare)), None);
        assert_eq!(join_line(None), None);
    }
}

pub(crate) fn host_store() -> fno::app_api::gateway_dial::HostStore {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    fno::app_api::gateway_dial::HostStore::new(
        home.join("Library/Application Support/fno-app/remote-hosts.json"),
    )
}

impl Root {
    fn pair_host(&mut self, text: String, cx: &mut Context<Self>) {
        use fno::app_api::gateway_dial as gateway;
        let Some(state) = self.hosts.as_mut() else {
            return;
        };
        if state.pairing {
            return;
        }
        let offer = match gateway::parse_offer(&text) {
            Ok(offer) if !offer.path.is_empty() && offer.expires_at > gateway::now_unix() => offer,
            _ => {
                state.note = Some(
                    "The pairing link is invalid, expired, or does not name a gateway.".into(),
                );
                return;
            }
        };
        state.pairing = true;
        state.code = None;
        state.field.clear();
        state.note = Some("Connecting…".into());
        let cancel = state.generation.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let cancelled = cancel.clone();
        cx.spawn(async move |this, cx| {
            while let Some(code) = rx.recv().await {
                if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                this.update(cx, |root, cx| {
                    if let Some(state) = root
                        .hosts
                        .as_mut()
                        .filter(|s| std::sync::Arc::ptr_eq(&s.generation, &cancelled))
                    {
                        state.code = Some(code);
                        state.note = None;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    gateway::pair(offer, &host_store(), &worker_cancel, |code| {
                        drop(tx.send(code.into()));
                    })
                })
                .await;
            this.update(cx, |root, cx| {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let Some(state) = root
                    .hosts
                    .as_mut()
                    .filter(|s| std::sync::Arc::ptr_eq(&s.generation, &cancel))
                else {
                    return;
                };
                state.pairing = false;
                state.code = None;
                match result {
                    Ok(outcome) => {
                        state.read_saved();
                        if let Some(reason) = outcome.refusal {
                            state.note = Some(format!("{} is paired. {reason}", outcome.host.name));
                            cx.notify();
                            return;
                        }
                        let host = outcome.host;
                        root.close_hosts(cx);
                        root.switch_target(
                            crate::link::Target::Remote {
                                session: host.session.clone(),
                                host,
                            },
                            cx,
                        );
                    }
                    Err(reason) => state.note = Some(reason.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
