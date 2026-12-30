//! The busy-gate family (x-ee5c): busy mode forces the bell notifications
//! panel open on its Questions tab, an operator close latches the window,
//! and the gate's own open unwinds on busy-clear. State assertions on
//! `view.bell`; the rows the Questions tab then renders are the panel's
//! existing contract, covered by the bell's own tests.

use super::*;
use crate::ui::client::bell::Tab;
use crate::ui::client::tests::{focus_agent, two_pane_view};

fn busy_view(pane: u64) -> View {
    let mut view = two_pane_view();
    view.layout.agents.push(busy_agent_row(pane));
    view
}

fn busy_agent_row(pane: u64) -> crate::proto::AgentRow {
    let mut a = focus_agent(pane);
    a.dnd = true;
    a
}

fn open_question(id: &str) -> crate::needs_overlay::QuestionItem {
    crate::needs_overlay::QuestionItem {
        id: id.into(),
        title: format!("need a ruling: {id}"),
        state: "open".into(),
        ..Default::default()
    }
}

fn seed_questions(view: &mut View, ids: &[&str]) {
    view.questions_fold = Some(crate::needs_overlay::QuestionsFold {
        items: ids.iter().map(|id| open_question(id)).collect(),
        ..Default::default()
    });
}

// AC1-HP: one dnd-armed row and a closed panel - the gate opens it and
// owns the open.
#[test]
fn busy_decisions_panel_busy_row_opens_a_closed_panel() {
    let mut view = two_pane_view();
    assert!(!view.bell.open, "the fixture's panel starts closed");
    view.layout.agents.push(busy_agent_row(11));
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open, "busy mode opens the closed panel");
    assert!(view.bell.busy_forced, "the gate owns the open");
}

// AC1-EDGE: no busy row - the gate holds the operator's prior state in
// both directions. A row held because the person is typing to it is not busy.
#[test]
fn busy_decisions_panel_clean_layout_moves_nothing() {
    let mut view = two_pane_view();
    bell::open(&mut view);
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open, "a hand-opened panel stays open");
    assert!(!view.bell.busy_forced, "the gate does not claim it");

    let mut view = two_pane_view();
    let mut held = busy_agent_row(11);
    held.held_conversation = true;
    held.mail_held = Some(1);
    view.layout.agents.push(held);
    bell::apply_busy_gate(&mut view);
    assert!(!view.bell.open, "a closed panel stays closed");

    // The hold ends while its queued prompt waits.
    let row = view.layout.agents.last_mut().expect("the held row");
    row.held_conversation = false;
    row.dnd = false;
    bell::apply_busy_gate(&mut view);
    assert!(
        !view.bell.open,
        "a queue left by the typing hold is not busy"
    );

    // It drains, and later mail on the same row counts again.
    view.layout.agents.last_mut().expect("the row").mail_held = Some(0);
    bell::apply_busy_gate(&mut view);
    view.layout.agents.last_mut().expect("the row").mail_held = Some(1);
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open, "a fresh queue opens the panel");
}

// AC2-HP: a close during busy latches the force-open off for the rest of
// the window; a fresh busy window opens the panel again.
#[test]
fn busy_decisions_panel_operator_close_latches_the_window() {
    let mut view = busy_view(11);
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open);
    bell::toggle(&mut view);
    assert!(!view.bell.open, "the operator's close stands");
    assert!(view.bell.busy_latch, "the dismissal latches");
    bell::apply_busy_gate(&mut view);
    assert!(!view.bell.open, "the latch holds for the window");
    view.layout.agents.clear();
    bell::apply_busy_gate(&mut view);
    assert!(
        !view.bell.busy_latch,
        "the dismissal lapses with the window"
    );
    view.layout.agents.push(busy_agent_row(12));
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open, "a fresh busy window opens the panel again");
}

// AC2-EDGE: a panel the operator opened by hand before busy armed never
// moves, in neither direction.
#[test]
fn busy_decisions_panel_hand_opened_panel_survives_busy_clear() {
    let mut view = two_pane_view();
    bell::open(&mut view);
    view.layout.agents.push(busy_agent_row(11));
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open);
    assert!(
        !view.bell.busy_forced,
        "the gate does not claim the hand open"
    );
    view.layout.agents.clear();
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open, "busy-clear leaves the hand open open");
}

// AC3-HP: the gate's force-open lands on Questions when open questions
// exist.
#[test]
fn busy_decisions_panel_force_open_picks_the_questions_tab() {
    let mut view = busy_view(11);
    seed_questions(&mut view, &["q-one", "q-two"]);
    view.bell.tab = Tab::System;
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open);
    assert_eq!(view.bell.tab, Tab::Questions, "busy reveals the asks");
}

// AC3-EDGE: with no open questions the operator's tab stands.
#[test]
fn busy_decisions_panel_no_open_questions_keeps_the_operator_tab() {
    let mut view = busy_view(11);
    seed_questions(&mut view, &["q-done"]);
    if let Some(fold) = view.questions_fold.as_mut() {
        for item in fold.items.iter_mut() {
            item.settled = true;
        }
    }
    view.bell.tab = Tab::System;
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.open);
    assert_eq!(view.bell.tab, Tab::System, "no open asks, no tab move");
}

// The force-open is passive: revealed, not modal. The keyboard routing and
// the mouse block read the flag, so a mid-typing reveal never steals input.
#[test]
fn busy_decisions_panel_force_open_is_revealed_passive() {
    let mut view = busy_view(11);
    bell::apply_busy_gate(&mut view);
    assert!(
        view.bell.busy_revealed,
        "the gate reveals, it does not take keys"
    );
    bell::adopt(&mut view);
    assert!(!view.bell.busy_revealed, "a touch adopts the reveal");
}

// The unwind and an explicit open both clear the reveal.
#[test]
fn busy_decisions_panel_unwind_and_ownership_clear_the_reveal() {
    let mut view = busy_view(11);
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.busy_revealed);
    view.layout.agents.clear();
    bell::apply_busy_gate(&mut view);
    assert!(!view.bell.open);
    assert!(!view.bell.busy_revealed, "the unwind clears the reveal");

    let mut view = busy_view(12);
    bell::apply_busy_gate(&mut view);
    assert!(view.bell.busy_revealed);
    bell::open_decisions(&mut view);
    assert!(!view.bell.busy_revealed, "an explicit open adopts");
}
