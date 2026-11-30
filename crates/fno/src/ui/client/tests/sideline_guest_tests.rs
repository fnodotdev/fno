//! Guest display-ref tests (x-e942, v135): the sideline's second rendering
//! of one row. A guest is display-only: it renders in the guested-into
//! section, folds under the same section budget, and clicks through to the
//! canonical pane. Lives beside the row emission and click code it answers
//! (file budget): the tests travel with the behavior they pin.

use super::*;

/// A live home-section row guested into squad 2.
fn guest_row(name: &str, pane: Option<u64>) -> AgentRow {
    let mut r = sv_agent(1, name, None, false);
    r.guest_of = vec![2];
    r.pane_id = pane;
    r
}

/// The display index of the row matching `pred`, if any.
fn row_at(v: &View, pred: impl Fn(&AgentRow) -> bool) -> Option<usize> {
    v.display_rows().iter().position(|r| match r {
        DisplayRow::Agent(a) | DisplayRow::Guest(a) => pred(a),
        _ => false,
    })
}

#[test]
fn guest_row_renders_once_per_workspace() {
    // (AC5) One canonical Agent row in its home section, one Guest row in
    // the guested-into section, and no third rendering.
    let mut v = two_pane_view();
    v.layout.agents = vec![guest_row("w", Some(5))];
    let rows = v.display_rows();
    let home = rows
        .iter()
        .position(|r| matches!(r, DisplayRow::Agent(a) if a.name == "w"));
    let guest = rows
        .iter()
        .position(|r| matches!(r, DisplayRow::Guest(a) if a.name == "w"));
    assert!(home.is_some() && guest.is_some(), "both renderings exist");
    assert_ne!(home, guest, "two distinct display rows");
    let count = rows
        .iter()
        .filter(|r| {
            matches!(
                r,
                DisplayRow::Agent(a) | DisplayRow::Guest(a) if a.name == "w"
            )
        })
        .count();
    assert_eq!(count, 2, "one Agent + one Guest, never more: {count}");
}

#[test]
fn guest_rows_never_double_render_in_their_own_squad() {
    // A stale client can guest a row into its own squad; the emission drops
    // the self-reference, so the section shows the Agent row only.
    let mut v = two_pane_view();
    let mut r = sv_agent(1, "self-guest", None, false);
    r.guest_of = vec![1];
    v.layout.agents = vec![r];
    let rows = v.display_rows();
    assert!(
        rows.iter()
            .any(|r| matches!(r, DisplayRow::Agent(a) if a.name == "self-guest")),
        "the canonical row renders"
    );
    assert!(
        !rows.iter().any(|r| matches!(r, DisplayRow::Guest(_))),
        "no guest row in the row's own section"
    );
}

#[test]
fn guest_overflow_folds_into_the_section_idle_fold() {
    // (AC6) Guests draw from the same budget: with SQUAD_ROW_CAP spent on
    // own idle rows, guest idle rows fold into the section's one `+N more`.
    let mut v = two_pane_view();
    let mut agents: Vec<AgentRow> = (0..8)
        .map(|i| sv_agent(1, &format!("own{i}"), None, false))
        .collect();
    // The guests live in workspace 2 and guest into 1, so they compete with
    // 1's own rows for one budget (a row guested into its own squad never
    // renders as a guest).
    for i in 0..3 {
        let mut g = sv_agent(2, &format!("g{i}"), None, false);
        g.guest_of = vec![1];
        agents.push(g);
    }
    v.layout.agents = agents;
    let rows = v.display_rows();
    let guest_shown = rows
        .iter()
        .filter(|r| matches!(r, DisplayRow::Guest(a) if a.name.starts_with('g')))
        .count();
    let fold = rows
        .iter()
        .any(|r| matches!(r, DisplayRow::IdleFold { hidden, .. } if *hidden >= 3));
    assert_eq!(
        guest_shown, 0,
        "the budget is spent on own rows; guests fold"
    );
    assert!(fold, "the merged overflow folds into one row");
}

#[test]
fn guest_click_focuses_the_canonical_pane() {
    // (AC7) A pane-hosted guest row clicks through to the pane it maps to:
    // the same FocusPane the Agent arm sends, never a second pane.
    let mut v = two_pane_view();
    v.layout.agents = vec![guest_row("w", Some(5))];
    let idx = row_at(&v, |a| a.name == "w").expect("guest row present");
    let hit = v.row_action(idx).expect("guest rows are actionable");
    let ChromeHit::Cmds(cmds) = hit else {
        panic!("expected commands, got {hit:?}");
    };
    assert!(
        cmds.contains(&Command::FocusPane(5)),
        "the guest click reaches the canonical pane: {cmds:?}"
    );
}

#[test]
fn guest_click_attaches_a_paneless_row() {
    // (AC8) A paneless guest row attaches by its reach_key, exactly like
    // the Agent arm - one door added to the one pane, never a second pane.
    let mut v = two_pane_view();
    let mut g = guest_row("bg", None);
    g.attach_id = Some("c19cd2c3".into());
    v.layout.agents = vec![g];
    let idx = row_at(&v, |a| a.name == "bg").expect("guest row present");
    let hit = v.row_action(idx).expect("guest rows are actionable");
    let ChromeHit::Cmds(cmds) = hit else {
        panic!("expected commands, got {hit:?}");
    };
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::AttachAgent { id, .. } if id == "c19cd2c3")),
        "the paneless guest attaches by reach_key: {cmds:?}"
    );
}

#[test]
fn guest_row_menu_carries_the_guest_commands() {
    // (AC9/AC10) A guested row's menu offers Show in workspace (another
    // workspace exists) and Stop showing here (the row holds a guest ref).
    let mut v = two_pane_view();
    v.layout.agents = vec![guest_row("w", Some(5))];
    let idx = row_at(&v, |a| a.name == "w").expect("guest row present");
    assert!(v.open_row_menu(idx, Anchor::Center), "the menu opens");
    let actions = &v.row_menu.as_ref().unwrap().actions;
    assert!(
        actions.contains(&MenuAction::ShowInWorkspace),
        "the show entry is offered"
    );
    assert!(
        actions.contains(&MenuAction::UnguestHere),
        "the stop entry is offered"
    );
}

#[test]
fn unguested_row_menu_omits_the_stop_entry() {
    // The stop entry exists to undo a guest ref; a row holding none must
    // never offer it (a menu that lies about its own state).
    let mut v = two_pane_view();
    v.layout.agents = vec![sv_agent(1, "plain", None, false)];
    let idx = row_at(&v, |a| a.name == "plain").expect("row present");
    assert!(v.open_row_menu(idx, Anchor::Center));
    let actions = &v.row_menu.as_ref().unwrap().actions;
    assert!(
        !actions.contains(&MenuAction::UnguestHere),
        "no stop entry on a row with no guest ref"
    );
}
