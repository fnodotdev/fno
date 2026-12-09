//! The settings modal's experimental tab: features still in progress, each
//! behind a toggle that is off until the operator turns it on. The choice
//! persists in config under `experimental.<name>`.

use super::*;

/// One experimental feature the settings tab can toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flag {
    PaneShare,
    OtherMachines,
}

/// The toggle states the settings tab and the menu's share rows render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Flags {
    pub(crate) pane_share: bool,
    pub(crate) other_machines: bool,
    /// The card layout nests workers under their lead (prefix+t).
    pub(crate) group_by_lead: bool,
    /// Knocks waiting on the running share; `None` while no share runs.
    pub(crate) share: Option<usize>,
}

impl Flag {
    pub(crate) const ALL: [Flag; 2] = [Flag::PaneShare, Flag::OtherMachines];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Flag::PaneShare => "pane share",
            Flag::OtherMachines => "other machines",
        }
    }

    /// What turning the flag on costs, beside its label.
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Flag::OtherMachines => "fleet map read every 15s",
            _ => "",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Flag::PaneShare => crate::view_store::EXPERIMENTAL_PANE_SHARE,
            Flag::OtherMachines => crate::view_store::EXPERIMENTAL_OTHER_MACHINES,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Flag::PaneShare => "experimental.pane_share",
            Flag::OtherMachines => "experimental.other_machines",
        }
    }

    pub(crate) fn on(self, flags: Flags) -> bool {
        match self {
            Flag::PaneShare => flags.pane_share,
            Flag::OtherMachines => flags.other_machines,
        }
    }
}

/// Write one flag to config without waiting. Outside a runtime (a unit test
/// built without one) the flip stays session-only.
pub(crate) fn persist(flag: Flag, on: bool) {
    if tokio::runtime::Handle::try_current().is_ok() {
        super::config_set::persist_in_background(flag.key(), on);
    }
}

/// Read one flag for a new session. A flag the view store held before config
/// took over moves into config once: an explicit on is kept, an off was the
/// default already.
pub(crate) fn load(flag: Flag) -> bool {
    let on = crate::view_store::load_experimental(flag.name());
    match crate::view_store::take_experimental(flag.name()) {
        Some(true) if !on => {
            persist(flag, true);
            true
        }
        _ => on,
    }
}

pub(crate) fn flags(view: &View) -> Flags {
    Flags {
        pane_share: view.experimental_pane_share,
        other_machines: view.machine_tree.on,
        group_by_lead: view.group_by_lead,
        share: view.share.as_ref().map(|s| s.waiting()),
    }
}

/// Flip one toggle, persist it, and rebuild the open settings modal so its
/// rows track it.
pub(crate) fn toggle(view: &mut View, flag: Flag) {
    let on = !flag.on(flags(view));
    match flag {
        Flag::PaneShare => {
            view.experimental_pane_share = on;
            if !on {
                view.share = None;
            }
        }
        Flag::OtherMachines => super::machine_tree::set_on(view, on),
    }
    persist(flag, on);
    let word = if on { "on" } else { "off" };
    view.set_notice(format!("experimental {}: {word}", flag.label()));
    view.reopen_settings_keeping_sel();
}
