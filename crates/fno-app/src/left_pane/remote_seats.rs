//! Which agents run on the other machines: one row to each agent of a live
//! host, under that host's own row. This machine's agents are the
//! workspaces' rows already, and a host that is not fresh has no current ones.

use super::{Mark, Row};
use crate::hq_page::{seat_key, Act};
use crate::window::Action;
use fno::app_api::client::org_seats::Machine;
use fno::app_api::lattice::LatticeState;

pub(super) fn rows(m: &Machine) -> Vec<Row> {
    if m.local || !m.fresh {
        return Vec::new();
    }
    m.leads
        .iter()
        .flat_map(|l| &l.seats)
        .map(|s| {
            // A parked agent waits on someone: the question mark's diamond.
            let state = match s.status {
                "writing" => Some(LatticeState::Working),
                "blocked" => Some(LatticeState::Blocked),
                "parked" => None,
                "unknown" => Some(LatticeState::Unmeasured),
                _ => Some(LatticeState::Idle),
            };
            Row::Item {
                label: format!("  {}", s.name),
                detail: s
                    .work
                    .as_ref()
                    .map_or_else(|| s.status.to_string(), |w| w.id.clone()),
                identity: None,
                pr_fact: None,
                pr: None,
                pr_url: None,
                card: None,
                state,
                question: state.is_none(),
                mark: Mark::None,
                action: Some(Action::Hq(Act::OpenAgent(seat_key(m, s)))),
            }
        })
        .collect()
}
