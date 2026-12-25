//! How a shot puts HQ into the state it asks for. A child of the window, so
//! it reaches the fields that hold the live feeds.

use gpui::Context;

use super::{Action, Root};
use crate::hq_page::{self, DemoFleet};
use fno::app_api::token_totals::TokenTotals;

impl Root {
    /// Paint a sample fleet. The poll and the link reader end first, or the
    /// next read would put the world back in its place.
    pub(super) fn sample_fleet(&mut self, count: usize) {
        self.poller = None;
        self._hq = None;
        self._reader = None;
        let demo = DemoFleet::new(count, fno::app_api::digest_overlay::now_secs());
        self.board = demo.board;
        let squad = self.layout.active_squad;
        self.layout.agents = demo.agents;
        for a in &mut self.layout.agents {
            a.squad = Some(squad);
        }
    }

    /// Open one HQ state through the action its click sends.
    pub(crate) fn shot_hq(&mut self, shot: crate::HqShot, cx: &mut Context<Self>) {
        // No click leads here: the first count is a state of the read.
        if shot == crate::HqShot::Counting {
            self.board.set_tokens(TokenTotals::of(Vec::new(), 24, 100));
            cx.notify();
        }
        if let Some(act) = hq_page::opens(self, shot) {
            self.act(Action::Hq(act), cx);
        }
    }
}
