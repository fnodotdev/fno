//! Mux prefix chords that open the app's own surfaces: the overlay chords and
//! the active-tab move.

use super::*;

impl Root {
    /// prefix+`<` / `>`: one `ReorderTab` for the active tab.
    pub(super) fn move_tab(&mut self, delta: i32, cx: &mut Context<Self>) {
        let squad = self
            .layout
            .squads
            .iter()
            .find(|s| s.id == self.layout.active_squad);
        match squad.and_then(|s| s.tabs.get(s.active_tab).map(|t| (s.id, t.id))) {
            Some((squad, tab)) => self.send(ClientMsg::Command(Command::ReorderTab {
                squad,
                tab,
                delta,
            })),
            None => self.say("no active tab to move".into(), cx),
        }
    }

    /// A fleet overlay chord: close the key sheet and palette, then open the
    /// app's surface. A second go-to chord leaves the palette open.
    pub(super) fn open_overlay(
        &mut self,
        overlay: keys::Overlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        match overlay {
            keys::Overlay::GoTo => {
                cx.notify();
                if self.goto.is_none() {
                    self.toggle_goto(&GoTo, window, cx);
                }
            }
            keys::Overlay::Review => {
                self.goto = None;
                self.sheet = false;
                let saved = &mut self.right.saved;
                saved.open = true;
                saved.folded.remove("fno.changes");
                if !saved.cards.iter().any(|c| c == "fno.changes") {
                    saved.cards.push("fno.changes".into());
                }
                record_ui_state(self, cx);
                cx.notify();
            }
            keys::Overlay::Settings => {
                if self.settings.is_none() {
                    let fonts = settings::mono_fonts(window);
                    self.open_settings_with(fonts, cx);
                }
            }
            keys::Overlay::Keys => {
                self.goto = None;
                self.sheet = true;
                cx.notify();
            }
            keys::Overlay::Find => self.find_open(cx),
            keys::Overlay::TabMenu => {
                let squad = self
                    .layout
                    .squads
                    .iter()
                    .find(|s| s.id == self.layout.active_squad);
                match squad.and_then(|s| s.tabs.get(s.active_tab)) {
                    Some(tab) => {
                        let id = tab.id;
                        let at =
                            gpui::point(gpui::px(self.left_w + 12.0), gpui::px(ui::TITLE_H + 8.0));
                        self.tab_menu_open(id, at, cx);
                    }
                    None => self.say("no active tab".into(), cx),
                }
            }
            keys::Overlay::Inbox | keys::Overlay::Board => {
                self.goto = None;
                self.sheet = false;
                let view = match overlay {
                    keys::Overlay::Inbox => MainView::Inbox,
                    _ => MainView::Orchestration,
                };
                self.show(view, cx);
                cx.notify();
            }
        }
    }
}
