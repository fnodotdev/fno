//! The per-project switch in the mods detail: who decides for this row in
//! the focused project, the actions beside the machine switch, and the
//! write itself. The write runs `fno config set --local` / `unset --local`
//! with the child's cwd in the focused project, so consent and audit stay
//! the CLI's. A project file never turns a mod that runs code on (AC13):
//! the app never offers the button, and the CLI reader withholds the
//! grant on every path. A target holding a dot splits the config key, so
//! it shows the line to hand-edit and writes nothing.

use super::*;

/// The write argv for a project switch: `Some(on)` sets the entry, `None`
/// removes it so the machine switch decides again. `None` for a target
/// holding a dot, which the app never writes.
pub(super) fn argv(target: &str, on: Option<bool>) -> Option<Vec<String>> {
    if target.contains('.') {
        return None;
    }
    let key = format!("mods.switches.{target}");
    Some(match on {
        Some(true) => vec![
            "config".into(),
            "set".into(),
            "--local".into(),
            key,
            "true".into(),
        ],
        Some(false) => vec![
            "config".into(),
            "set".into(),
            "--local".into(),
            key,
            "false".into(),
        ],
        None => vec!["config".into(), "unset".into(), "--local".into(), key],
    })
}

/// Run off the UI thread by the plugins thread (`Ask::ProjectSwitch`).
pub(super) fn write(
    target: &str,
    on: Option<bool>,
    dir: &std::path::Path,
) -> Result<(), ReadFailed> {
    let Some(argv) = argv(target, on) else {
        return Err(ReadFailed(format!(
            "{target} holds a dot; add its switch line by hand"
        )));
    };
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    feed::fno_json_in(&words, dir).map(|_| ())
}

/// Which project actions the row offers. The way back (`use_machine`) is
/// true only when the project already names the mod; `project_on` is true
/// only for a mod that runs no code while the project is silent, so a
/// project file never turns a code mod on (AC13). `project_off` is always
/// true while the project is silent: withholding is the safe direction.
pub(super) fn offers(c: &Component) -> (bool, bool, bool) {
    let silent = matches!(c.decided_by.as_deref(), None | Some("machine"));
    (!silent, silent, silent && !c.runs_code)
}

/// The one-line answer to "who decides here", from the row's `decided_by`
/// and `project_file`. `None` when the machine switch decides: the row
/// already says that.
pub(super) fn decider_line(c: &Component) -> Option<String> {
    let file = c.project_file.as_deref().unwrap_or(".fno/config.toml");
    match c.decided_by.as_deref() {
        Some("project") => {
            let state = if c.enabled { "On" } else { "Off" };
            Some(format!("{state} in this project, set in {file}."))
        }
        Some("this_mac") => Some("This project agrees with this Mac.".into()),
        Some("project_request") => Some("This project asks for it; this Mac keeps it off.".into()),
        _ => None,
    }
}

/// The note under the controls row: the hand-edit line for a target
/// holding a dot, else the decider line.
pub(super) fn notes(want: &str, c: &Component, p: &Palette) -> Option<gpui::Div> {
    // A built-in row takes no project entry, and with no project file there
    // is no file to add one to.
    if native(c) {
        return None;
    }
    let file = c.project_file.as_deref()?;
    let line = if want.contains('.') {
        format!("Add \"{want}\" = false (or true) under [mods.switches] in {file} by hand.")
    } else {
        decider_line(c)?
    };
    Some(ui::text(line, Role::Meta, p))
}

/// The project actions beside the machine switch in the detail's controls
/// row: a project file governs layouts the way it governs mods, so they
/// get the same buttons. `None` for native rows (the mux runs them built
/// in) and when no workspace is focused, since there is no project to
/// write in.
pub(super) fn controls(
    want: &str,
    c: &Component,
    page: &Page,
    p: &Palette,
    cx: &mut Context<Root>,
) -> Option<gpui::Div> {
    // No project file means no project to write in: the focused folder is
    // the home folder, whose file is the machine's own.
    if native(c) || page.focused.is_none() || c.project_file.is_none() {
        return None;
    }
    // The config doors split a key on `.`, so a dotted target shows the line
    // to add by hand and no buttons.
    if want.contains('.') {
        return None;
    }
    let (way_back, project_off, project_on) = offers(c);
    let mut row = div().flex().flex_row().items_center().gap_2();
    if way_back {
        row = row.child(
            ui::button(
                "ext-proj-machine",
                "Use this Mac's setting",
                Button::Quiet,
                p,
            )
            .on_click(super::on(Act::Project(want.to_string(), None), cx)),
        );
    } else {
        if project_off {
            row = row.child(
                ui::button("ext-proj-off", "Off in this project", Button::Quiet, p)
                    .on_click(super::on(Act::Project(want.to_string(), Some(false)), cx)),
            );
        }
        if project_on {
            row = row.child(
                ui::button("ext-proj-on", "On in this project", Button::Quiet, p)
                    .on_click(super::on(Act::Project(want.to_string(), Some(true)), cx)),
            );
        }
    }
    Some(row)
}

/// A project-switch press: build the argv, hand it to the plugins thread,
/// and hold the target until the reply lands. A press with no focused
/// project, with the answer still out, or on a dotted target does nothing.
pub(super) fn press(page: &mut Page, want: String, on: Option<bool>) {
    if page.pending.contains(&want) || page.focused.is_none() {
        return;
    }
    if page.ask(Ask::ProjectSwitch {
        target: want.clone(),
        on,
        dir: page.focused.clone().expect("focused checked above"),
    }) {
        page.pending.insert(want);
    }
}

/// The notice a landed project switch shows.
pub(super) fn notice(target: &str, asked: Option<bool>, done: &Result<(), ReadFailed>) -> String {
    match done {
        Err(e) => e.0.clone(),
        Ok(()) => match asked {
            Some(true) => format!("{target} is on in this project"),
            Some(false) => format!("{target} is off in this project"),
            None => format!("{target} follows this Mac again"),
        },
    }
}

/// The "project" shot state: a project-decided row selected, so the detail
/// shows the decider line and the way back.
pub(super) fn seed(page: &mut super::Page) {
    *page = super::Page::default();
    page.read = true;
    page.focused = Some(std::path::PathBuf::from("/demo/workspace"));
    page.rows = super::feed::parse_installed(Ok(br#"{"packs":[{"pack_id":"demo-panels","mods":[
            {"id":"notes","title":"Review notes","kind":"feed","enabled":true,
             "summary":"Read the project review notes",
             "decided_by":"project","project_file":"/demo/workspace/.fno/config.toml"},
            {"id":"nightly","title":"Nightly sweep","kind":"run","runs_code":true,"enabled":false,
             "summary":"Runs the nightly sweep","run":["demo-sweep"],
             "project_file":"/demo/workspace/.fno/config.toml"}
        ]}]}"#
        .to_vec()))
    .unwrap_or_default()
    .rows;
    page.notes = vec![String::from(
        "demo/ghost in /demo/workspace/.fno/config.toml names no installed mod or layout; machine switches apply",
    )];
    page.selected = Some("demo-panels/notes".into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(decided_by: Option<&str>, runs_code: bool) -> Component {
        Component {
            id: "demo/clock".into(),
            title: "Clock".into(),
            enabled: false,
            decided_by: decided_by.map(String::from),
            project_file: Some("/demo/workspace/.fno/config.toml".into()),
            runs_code,
            kind: "feed".into(),
            summary: String::new(),
            preview: String::new(),
            recipe: String::new(),
            enabled_machine: None,
            run: None,
            view: None,
            commit: String::new(),
        }
    }

    /// The write shape is the CLI's: `config set --local` in the project,
    /// or `unset --local` for the way back. A dotted target writes nothing.
    #[test]
    fn argv_matches_the_project_doors() {
        assert_eq!(
            argv("demo/clock", Some(false)),
            Some(vec![
                "config".into(),
                "set".into(),
                "--local".into(),
                "mods.switches.demo/clock".into(),
                "false".into()
            ])
        );
        assert_eq!(
            argv("demo/clock", None),
            Some(vec![
                "config".into(),
                "unset".into(),
                "--local".into(),
                "mods.switches.demo/clock".into()
            ])
        );
        assert_eq!(argv("pack.dotted", Some(true)), None);
    }

    /// A project file never turns a mod that runs code on (AC13): the
    /// on-offer exists only for a no-code row while the project is silent,
    /// and the way back exists only once the project names the mod.
    #[test]
    fn offers_never_turn_a_code_mod_on() {
        let silent = row(None, false);
        assert_eq!(offers(&silent), (false, true, true));
        let code = row(None, true);
        assert_eq!(offers(&code), (false, true, false));
        let named = row(Some("project"), false);
        assert_eq!(offers(&named), (true, false, false));
        let named_code = row(Some("project"), true);
        assert_eq!(offers(&named_code), (true, false, false));
        let asks = row(Some("project_request"), false);
        assert_eq!(offers(&asks), (true, false, false));
        // A layout row has no kind and gets the same project actions.
        let mut layout = row(Some("machine"), false);
        layout.kind = String::new();
        assert_eq!(offers(&layout), (false, true, true));
    }

    /// Each decider reads as its own sentence, and a machine-decided row
    /// adds no line (the row already says the machine decides).
    #[test]
    fn decider_lines_name_the_decider() {
        let mut c = row(Some("project"), false);
        let project = decider_line(&c).expect("project line");
        assert_eq!(
            project,
            "Off in this project, set in /demo/workspace/.fno/config.toml."
        );
        c.decided_by = Some("this_mac".into());
        assert_eq!(
            decider_line(&c).as_deref(),
            Some("This project agrees with this Mac.")
        );
        c.decided_by = Some("project_request".into());
        let asks = decider_line(&c).expect("project_request line");
        assert!(asks.contains("asks for it"));
        c.decided_by = Some("machine".into());
        assert_eq!(decider_line(&c), None);
        c.decided_by = None;
        assert_eq!(decider_line(&c), None);
    }

    /// A landed switch reads as the state it asked for, and a failed write
    /// carries the CLI's words.
    #[test]
    fn notice_reads_as_the_asked_state() {
        let off = notice("demo/clock", Some(false), &Ok(()));
        assert_eq!(off, "demo/clock is off in this project");
        let on = notice("demo/clock", Some(true), &Ok(()));
        assert_eq!(on, "demo/clock is on in this project");
        let back = notice("demo/clock", None, &Ok(()));
        assert_eq!(back, "demo/clock follows this Mac again");
        let failed = notice("demo/clock", Some(false), &Err(ReadFailed("no".into())));
        assert_eq!(failed, "no");
    }
}
