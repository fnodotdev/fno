//! The Codex and OpenCode groups under the Claude group on the Mods page.
//! A harness that is not installed has no group. Each one is read on its own
//! thread, so a slow one holds nothing else.

use super::claude::{button, load_error, Click};
use super::*;
use fno::app_api::harness_plugins::{self as feed, Harness, Plugin};

pub(super) struct Group {
    pub(super) harness: Harness,
    pub(super) installed: bool,
    pub(super) reading: bool,
    pub(super) plugins: Vec<Plugin>,
    pub(super) error: Option<ReadFailed>,
    pub(super) removing: HashSet<String>,
}

pub(super) fn groups() -> Vec<Group> {
    Harness::ALL
        .into_iter()
        .map(|harness| Group {
            harness,
            installed: false,
            reading: false,
            plugins: Vec::new(),
            error: None,
            removing: HashSet::new(),
        })
        .collect()
}

impl Group {
    /// Note whether the harness is installed, and say whether to start a read.
    pub(super) fn start(&mut self) -> bool {
        self.installed = feed::installed(self.harness.program());
        if !self.installed {
            self.plugins.clear();
            self.error = None;
            return false;
        }
        !std::mem::replace(&mut self.reading, true)
    }

    pub(super) fn listed(&mut self, read: Result<Vec<Plugin>, ReadFailed>) {
        self.reading = false;
        match read {
            Ok(rows) => {
                self.plugins = rows;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// The notice to show when the uninstall failed.
    pub(super) fn removed(&mut self, spec: &str, done: Result<(), ReadFailed>) -> Option<String> {
        self.removing.remove(spec);
        match done {
            Ok(()) => {
                self.plugins.retain(|p| p.remove.as_deref() != Some(spec));
                None
            }
            Err(e) => Some(e.0),
        }
    }
}

pub(super) fn render(
    root: &Root,
    cx: &mut Context<Root>,
    groups: &[Group],
    confirm: Option<&str>,
    mut out: Stateful<Div>,
) -> Stateful<Div> {
    let p = root.palette;
    for group in groups.iter().filter(|g| g.installed) {
        let harness = group.harness;
        let id = harness.program();
        out = out.child(ui::text(harness.title(), Role::Label, &p));
        if group.reading {
            out = out.child(ui::text("Reading…", Role::Meta, &p));
        }
        if let Some(e) = &group.error {
            let message = load_error(&harness.list_command(), e, group.plugins.is_empty());
            out = out.child(ui::text(message, Role::Body, &p).text_color(rgb(p.warn)));
        }
        if let Some(spec) = confirm.filter(|_| harness == Harness::Opencode) {
            out = out.child(
                div()
                    .p_3()
                    .border_1()
                    .border_color(rgb(p.warn))
                    .child(ui::text(
                        format!("Uninstall {spec}? It leaves your OpenCode configuration."),
                        Role::Body,
                        &p,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .pt_2()
                            .child(button(
                                root,
                                cx,
                                "opencode-remove-confirm".into(),
                                "Uninstall",
                                Click::RemoveConfirm,
                            ))
                            .child(button(
                                root,
                                cx,
                                "opencode-remove-cancel".into(),
                                "Cancel",
                                Click::RemoveCancel,
                            )),
                    ),
            );
        }
        for (i, plugin) in group.plugins.iter().enumerate() {
            let version = if plugin.version.is_empty() {
                String::new()
            } else {
                format!(" · {}", plugin.version)
            };
            let row = ui::row(
                ElementId::Name(format!("{id}-plugin-{i}").into()),
                false,
                &p,
            )
            .child(ui::text(
                format!(
                    "{}{version} · {}",
                    plugin.name,
                    if plugin.enabled { "On" } else { "Off" }
                ),
                Role::Body,
                &p,
            ));
            let row = match &plugin.remove {
                Some(spec) => row.child(button(
                    root,
                    cx,
                    format!("{id}-remove-{i}"),
                    if group.removing.contains(spec) {
                        "Waiting…"
                    } else {
                        "Uninstall"
                    },
                    Click::Remove(spec.clone()),
                )),
                None => row,
            };
            out = out.child(row);
        }
    }
    out
}
