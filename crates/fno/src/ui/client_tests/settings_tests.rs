//! The settings modal on its real key and tap paths: every chunk goes
//! through `handle_stdin`, and the echo checks read the composed frame.

use super::*;
use crate::client::input_field::InputField;

/// Settings open on `tab`, on a 30x100 terminal.
fn settings_on(tab: SettingsTab) -> View {
    let mut v = two_pane_view();
    v.settings_tab = tab;
    v.aux = Some(v.build_settings_modal());
    v
}

struct Keys {
    scanner: Scanner,
    carry: Vec<u8>,
    buf: Vec<u8>,
}

impl Keys {
    fn new() -> Self {
        Keys {
            scanner: Scanner::default(),
            carry: Vec::new(),
            buf: Vec::new(),
        }
    }

    async fn send(&mut self, v: &mut View, bytes: &[u8]) {
        handle_stdin(v, &mut self.scanner, &mut self.carry, bytes, &mut self.buf)
            .await
            .unwrap();
        assert!(self.buf.is_empty(), "settings keys never reach a pane");
    }

    /// A left press and release on the settings cell showing `needle`.
    async fn tap(&mut self, v: &mut View, needle: &str) {
        let (row, col) = aux_cell(v, needle);
        for end in ['M', 'm'] {
            let report = format!("\x1b[<0;{};{}{end}", col + 1, row + 1);
            self.send(v, report.as_bytes()).await;
        }
    }
}

/// The screen cell where `needle` starts inside the open aux popup.
fn aux_cell(v: &View, needle: &str) -> (u16, u16) {
    let r = v.aux.as_ref().expect("settings open").popup.render(v.term);
    r.lines
        .iter()
        .enumerate()
        .find_map(|(i, l)| {
            let at = l.text.find(needle)?;
            Some((
                (r.origin.0 + i) as u16,
                (r.origin.1 + l.text[..at].chars().count()) as u16,
            ))
        })
        .unwrap_or_else(|| panic!("{needle:?} is not on the popup"))
}

/// The composed frame, row by row.
fn frame_text(v: &mut View) -> Vec<String> {
    crate::vt::frame_text(&v.compose())
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn settings_rows() {
    // The Keys rows and the assertion both read FNO_CONFIG from the process
    // env; hold the environment lock so a parallel IsolatedConfig cannot
    // flip it between the two reads.
    let _env = crate::digest_overlay::ENVIRONMENT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let v = two_pane_view();
    let (rows, actions) = v.settings_rows_for(SettingsTab::Theme);
    // One ApplyTheme action per shipped theme, in display order.
    let names: Vec<&str> = actions
        .iter()
        .filter_map(|a| match a {
            AuxAction::ApplyTheme(n) => Some(n.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, crate::theme::THEME_NAMES.to_vec());
    assert!(
        rows.iter()
            .any(|r| matches!(r, PopupRow::Entry { glyph, .. } if glyph == "●")),
        "active theme is marked"
    );
    assert!(matches!(
        rows.last(),
        Some(PopupRow::Entry { label, .. }) if label == "add theme file"
    ));

    let (rows, actions) = v.settings_rows_for(SettingsTab::General);
    assert!(actions.contains(&AuxAction::ToggleHoverFocus));
    assert!(actions.contains(&AuxAction::ToggleResourceMeter));
    assert!(rows.iter().all(|row| !matches!(
        row,
        PopupRow::Entry { hint, .. } if hint == "session only"
    )));

    // The experimental tab holds one toggle per flag, paired by index.
    let (rows, actions) = v.settings_rows_for(SettingsTab::Experimental);
    let labels: Vec<&str> = rows
        .iter()
        .filter_map(|r| match r {
            PopupRow::Entry { glyph, label, .. } if glyph == "☐" => Some(label.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels,
        ["pane share", "other machines · fleet map read every 15s"]
    );
    assert_eq!(
        actions,
        experimental::Flag::ALL.map(AuxAction::ToggleExperimental)
    );
}

#[tokio::test]
async fn settings_tabs_switch_by_tab_and_by_tap() {
    // The cycle passes through Config, whose entry resets the tab's
    // process-global state: hold the gate the Config tests hold.
    let _gate = config_page::test_gate();
    let mut v = settings_on(SettingsTab::General);
    let mut keys = Keys::new();
    // The tab cycle walks the header order and wraps, never leaving the
    // modal: general, config, theme, colors, experimental, remote hosts,
    // mods, general.
    for want in [
        SettingsTab::Config,
        SettingsTab::Theme,
        SettingsTab::Colors,
        SettingsTab::Experimental,
        SettingsTab::RemoteHosts,
        SettingsTab::Mods,
        SettingsTab::General,
    ] {
        keys.send(&mut v, b"\t").await;
        assert_eq!(v.settings_tab, want);
        assert!(
            v.aux.is_some() && v.keys_modal.is_none(),
            "tab stays in settings"
        );
    }
    let tabs: Vec<&str> = v
        .aux
        .as_ref()
        .unwrap()
        .popup
        .chrome
        .tabs
        .iter()
        .map(|(t, _)| t.as_str())
        .collect();
    assert_eq!(
        tabs,
        [
            "general",
            "config",
            "theme",
            "colors",
            "experimental",
            "remote hosts",
            "mods"
        ]
    );
    // A hover over a tab label moves no row selection.
    let sel = v.aux.as_ref().unwrap().popup.sel;
    let (row, col) = aux_cell(&v, "colors");
    keys.send(
        &mut v,
        format!("\x1b[<35;{};{}M", col + 1, row + 1).as_bytes(),
    )
    .await;
    assert_eq!(v.aux.as_ref().unwrap().popup.sel, sel);
    keys.tap(&mut v, "colors").await;
    assert_eq!(v.settings_tab, SettingsTab::Colors);
    keys.tap(&mut v, "experimental").await;
    assert_eq!(v.settings_tab, SettingsTab::Experimental);
    // A toggle here flips the flag and keeps the settings modal open on
    // the same tab, its glyph tracking the new state.
    keys.tap(&mut v, "pane share").await;
    assert!(v.experimental_pane_share);
    assert_eq!(v.settings_tab, SettingsTab::Experimental);
    assert!(v.aux.as_ref().unwrap().popup.rows.iter().any(|r| matches!(
        r,
        PopupRow::Entry { glyph, label, .. } if glyph == "☑" && label == "pane share"
    )));
    // Keybindings lives on the main menu: its row opens the which-key
    // table, the prefix line leads, and the editor button rides the table.
    v.open_sideline_menu(Anchor::Center);
    keys.tap(&mut v, "keybindings").await;
    let m = v.keys_modal.as_ref().expect("the which-key table opens");
    assert!(matches!(
        m.popup.rows.first(),
        Some(PopupRow::Entry { glyph, label, .. })
            if *glyph == crate::keys::prefix_display() && label == "prefix"
    ));
    let edit = m.edit_row.expect("the table carries an editor button");
    assert!(matches!(
        &m.popup.rows[edit],
        PopupRow::FullWidth(l) if l.starts_with("[ edit keys in ") && l.ends_with(" ]")
    ));
}
#[tokio::test]
async fn lane_custom_entry_enter_refuses_an_invalid_color_without_saving() {
    let mut v = settings_on(SettingsTab::Colors);
    let mut keys = Keys::new();
    let mut buf = Vec::new();
    let custom = AuxAction::LaneColorCustom("route".into(), "zai".into());
    execute_aux_action(&mut v, custom, &mut buf).await.unwrap();
    keys.send(&mut v, b"#12a").await;
    assert!(frame_text(&mut v)
        .iter()
        .any(|l| l.contains("route.zai: #12a ")));
    keys.send(&mut v, b"\r").await;
    assert!(
        v.notice
            .as_ref()
            .is_some_and(|(text, _)| text.contains("invalid color (name, indexed(n), #rrggbb)")),
        "the refusal names the accepted shapes: {:?}",
        v.notice
    );
    assert_eq!(
        v.lane.custom_entry.as_ref().map(InputField::text),
        Some("#12a"),
        "nothing saved; the field stays open for a fix"
    );
}

/// The Mods tab: one switch per mod from `ls --json`, a built-in view
/// without one, and a failed read as one notice row with no mod rows.
#[test]
fn mods_tab_lists_switches_and_names_a_failed_read() {
    use crate::client::mods::{act, parse_installed, Act, ReadFailed};
    let listing = br#"{"packs": [{"pack_id": "p", "mods": [
        {"id": "on", "title": "On", "enabled": true, "kind": "feed", "preview": "/x.png"},
        {"id": "off", "title": "Off", "enabled": false, "kind": "run", "runs_code": true,
         "run": ["sh", "-c", "echo hi"], "decided_by": "project_request"},
        {"id": "board", "title": "Board", "enabled": true, "kind": "native"}]}]}"#;
    let mut v = two_pane_view();
    v.mods.installed = Some(parse_installed(Ok(listing.to_vec())));
    let (rows, actions) = v.settings_rows_for(SettingsTab::Mods);
    let text = format!("{rows:?}");
    assert!(text.contains("☑") && text.contains("☐"), "{text}");
    assert!(
        text.contains("Board · p/board") && text.contains("Built in"),
        "{text}"
    );
    assert!(text.contains("Runs code"), "{text}");
    assert!(text.contains("This project asks for it"), "{text}");
    let switches: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            AuxAction::Mod(Act::Switch(t, on)) => Some((t.as_str(), *on)),
            _ => None,
        })
        .collect();
    assert_eq!(switches, [("p/on", false), ("p/off", true)]);

    // Turning on a mod that runs code asks again and shows the argv.
    act(&mut v, Act::Switch("p/off".into(), true));
    let (rows, actions) = v.settings_rows_for(SettingsTab::Mods);
    let text = format!("{rows:?}");
    assert!(text.contains("Runs code: sh -c 'echo hi'"), "{text}");
    assert!(actions.contains(&AuxAction::Mod(Act::Confirm("p/off".into()))));
    v.mods.confirm = None;

    v.mods.installed = Some(parse_installed(Err(ReadFailed(
        "`fno config plugin ls --json` exited 1".into(),
    ))));
    let (rows, actions) = v.settings_rows_for(SettingsTab::Mods);
    let text = format!("{rows:?}");
    assert!(
        text.contains("`fno config plugin ls --json` exited 1"),
        "{text}"
    );
    assert!(!actions
        .iter()
        .any(|a| matches!(a, AuxAction::Mod(Act::Switch(..)))));
}

/// The Config tab lists one row per schema leaf behind the filter box, and
/// the query narrows it.
#[tokio::test]
async fn config_tab_lists_the_schema_and_filters() {
    let _gate = config_page::test_gate();
    let mut v = settings_on(SettingsTab::Config);
    // The tab's state is process-global; open fresh, not on a prior test's
    // query.
    config_page::reset();
    config_page::ensure_loaded().await;
    let (rows, actions) = v.settings_rows_for(SettingsTab::Config);
    assert!(actions.is_empty(), "Config rows run through the list");
    let entries = rows
        .iter()
        .filter(|r| matches!(r, PopupRow::Entry { .. }))
        .count();
    // One row per schema leaf, except the eighteen `paths.*` leaves fold
    // into one Paths group row.
    assert_eq!(entries, 456);
    // The fold: one Paths row carries the count and the override state in
    // its dim column, and the path roots no longer crowd the top level.
    assert!(
        rows.iter().any(|r| matches!(
            r,
            PopupRow::Entry { label, hint, .. }
                if label == "Paths" && hint.starts_with("18 · ")
        )),
        "the Paths group row paints its count and override summary"
    );
    let top: Vec<&str> = rows
        .iter()
        .filter_map(|r| match r {
            PopupRow::Entry { label, .. } => Some(label.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        top.first(),
        Some(&"State folder"),
        "the state root leads the list"
    );
    assert_eq!(
        top.last(),
        Some(&"Paths"),
        "the folded group closes the list"
    );
    assert!(
        !rows
            .iter()
            .any(|r| matches!(r, PopupRow::Entry { label, .. } if label == "Node briefs folder")),
        "the folded path roots stay inside the group"
    );
    let mut keys = Keys::new();
    keys.send(&mut v, b"notify_on_done").await;
    let (rows, _) = v.settings_rows_for(SettingsTab::Config);
    let labels: Vec<&str> = rows
        .iter()
        .filter_map(|r| match r {
            PopupRow::Entry { label, .. } => Some(label.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels,
        ["Notify when an agent is done"],
        "the label says what the setting is"
    );
    assert!(
        !rows.iter().any(|r| matches!(r, PopupRow::Sub(_))),
        "no dim key line paints under a row; the key rides the pinned line"
    );
}

/// Enter on a choice-page row opens the page without writing; Esc closes it
/// and the value stays.
#[tokio::test]
async fn config_tab_page_opens_and_esc_cancels() {
    let _gate = config_page::test_gate();
    let mut v = settings_on(SettingsTab::Config);
    config_page::reset();
    config_page::ensure_loaded().await;
    let mut keys = Keys::new();
    keys.send(&mut v, b"autonomy.mode").await;
    // The one filtered row is a page row: Enter opens the page.
    keys.send(&mut v, b"\r").await;
    let page_rows = config_page::rows();
    let glyphs: Vec<&str> = page_rows
        .iter()
        .filter_map(|r| match r {
            PopupRow::Entry { glyph, .. } => Some(glyph.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(glyphs.len(), 3, "one row per option on the page");
    assert_eq!(
        glyphs.iter().filter(|g| **g == "✓").count(),
        1,
        "the check marks the current value; no number column"
    );
    // Esc closes the page; the list is back, value unchanged. A lone ESC on
    // a real read is held; the live loop's quiet window releases it through
    // the flush this call drives (handle_stdin short-circuits empty chunks,
    // so no empty send can reach it).
    keys.send(&mut v, b"\x1b").await;
    crate::client::overlay_keys::flush_lone_esc(&mut v, &mut keys.scanner, &mut keys.buf)
        .await
        .unwrap();
    let rows = config_page::rows();
    assert!(
        rows.iter().any(|r| matches!(
            r,
            PopupRow::Entry { label, .. } if label == "Autonomy mode"
        )),
        "back to the list: the filtered row paints again"
    );
}
