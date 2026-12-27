use super::harness::{self, Group};
use super::skill_rows::{self, Skills};
use super::*;
use fno::app_api::claude_feed as feed;
use fno::app_api::harness_plugins::{self as other, Harness, Plugin as OtherPlugin};
use fno::app_api::skills_feed;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Click {
    Section(usize),
    Switch(String, bool),
    Confirm,
    Cancel,
    Install,
    Check(feed::Connector),
    Login(feed::Connector),
    Remove(String),
    RemoveConfirm,
    RemoveCancel,
    Skill(PathBuf, skills_feed::Harness, bool),
    SkillArm(PathBuf, skills_feed::Harness),
    SkillCancel,
}
#[derive(Clone)]
pub(super) enum Work {
    Read(PathBuf),
    Switch(PathBuf, String, bool),
    Check(PathBuf, feed::Connector),
    Pane(Vec<String>, u64, String),
    List(Harness, PathBuf),
    Remove(PathBuf, String),
    Skill(PathBuf, Box<skills_feed::Row>, skills_feed::Harness, bool),
}
pub(super) enum Answer {
    Read(
        PathBuf,
        Result<Vec<feed::Plugin>, ReadFailed>,
        feed::ConnectorRead,
        skills_feed::Read,
    ),
    Switch(PathBuf, String, bool, Result<(), ReadFailed>),
    Pane(Result<(), ReadFailed>),
    Checked(PathBuf, feed::Connector, String),
    Listed(Harness, PathBuf, Result<Vec<OtherPlugin>, ReadFailed>),
    Removed(PathBuf, String, Result<(), ReadFailed>),
    Skill(
        PathBuf,
        PathBuf,
        skills_feed::Harness,
        Result<(), ReadFailed>,
        skills_feed::Read,
    ),
}
pub(super) struct Page {
    pub(super) section: usize,
    project: PathBuf,
    plugins: Vec<feed::Plugin>,
    connectors: Vec<feed::Connector>,
    skills: Skills,
    plugin_error: Option<ReadFailed>,
    connector_error: Option<ReadFailed>,
    notice: Option<String>,
    checks: HashMap<(String, String), String>,
    counts: HashMap<String, usize>,
    checking: HashSet<(String, String)>,
    reading: bool,
    pending: HashSet<String>,
    confirm: Option<String>,
    claude_installed: bool,
    others: Vec<Group>,
    remove_confirm: Option<String>,
    pub(super) install: LineField,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            section: 0,
            project: PathBuf::new(),
            plugins: Vec::new(),
            connectors: Vec::new(),
            skills: Skills::default(),
            plugin_error: None,
            connector_error: None,
            notice: None,
            checks: HashMap::new(),
            counts: HashMap::new(),
            checking: HashSet::new(),
            reading: false,
            pending: HashSet::new(),
            confirm: None,
            claude_installed: true,
            others: harness::groups(),
            remove_confirm: None,
            install: LineField::new(512),
        }
    }
}

pub(super) fn read(project: PathBuf) -> Answer {
    let connectors = feed::connectors(&project);
    let plugins = feed::plugins(&project);
    let skills = skill_rows::read(&project);
    Answer::Read(project, plugins, connectors, skills)
}
/// The answer when no thread could be started for `work`.
pub(super) fn start_failed(work: Work, reason: String) -> Answer {
    let error = ReadFailed(format!("reader did not start: {reason}"));
    match work {
        Work::Read(project) => Answer::Read(
            project,
            Err(error.clone()),
            feed::ConnectorRead {
                rows: Vec::new(),
                errors: vec![error],
                refreshed: Vec::new(),
            },
            skills_feed::Read::default(),
        ),
        Work::Switch(project, id, on) => Answer::Switch(project, id, on, Err(error)),
        Work::Check(project, name) => Answer::Checked(project, name, error.0),
        Work::Pane(..) => Answer::Pane(Err(error)),
        Work::List(harness, project) => Answer::Listed(harness, project, Err(error)),
        Work::Remove(project, spec) => Answer::Removed(project, spec, Err(error)),
        Work::Skill(project, row, harness, _) => Answer::Skill(
            project,
            row.real,
            harness,
            Err(error),
            skills_feed::Read::default(),
        ),
    }
}
pub(super) fn perform(work: Work) -> Answer {
    match work {
        Work::Read(project) => read(project),
        Work::Switch(project, id, on) => {
            let result = feed::switch(&project, &id, on);
            Answer::Switch(project, id, on, result)
        }
        Work::Check(project, name) => {
            let status = match super::feed::command_output(
                std::path::Path::new("claude"),
                &["mcp", "list"],
                Some(&project),
                Some(30),
            ) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    feed::connector_status(&text, &name.claude_name).to_string()
                }
                Err(_) => "Claude connector check failed or timed out".into(),
            };
            Answer::Checked(project, name, status)
        }
        Work::Pane(command, anchor, server) => Answer::Pane(super::feed::run_command_in_pane(
            &command,
            "Claude",
            anchor,
            Some(&server),
        )),
        Work::List(harness, project) => {
            let read = other::plugins(harness, &project);
            Answer::Listed(harness, project, read)
        }
        Work::Remove(project, spec) => {
            let done = other::remove_opencode(&project, &spec);
            Answer::Removed(project, spec, done)
        }
        Work::Skill(project, row, harness, on) => {
            let (done, read) = skill_rows::switch(&project, &row, harness, on);
            Answer::Skill(project, row.real, harness, done, read)
        }
    }
}
impl Page {
    pub(super) fn apply(&mut self, answer: Answer) {
        match answer {
            Answer::Read(project, plugins, connectors, skills) if project == self.project => {
                self.reading = false;
                match plugins {
                    Ok(rows) => {
                        self.counts = rows
                            .iter()
                            .filter_map(|p| feed::skill_count(p).map(|count| (p.id.clone(), count)))
                            .collect();
                        self.plugins = rows;
                        self.plugin_error = None;
                    }
                    Err(e) => self.plugin_error = Some(e),
                }
                let mut rows = connectors.rows;
                for p in &self.plugins {
                    rows.extend(
                        p.mcp_servers
                            .keys()
                            .map(|name| feed::Connector::plugin(name.clone(), &p.id)),
                    );
                }
                self.connector_error = connectors.errors.first().cloned();
                if self.connector_error.is_none() {
                    self.connectors = rows;
                } else {
                    self.connectors
                        .retain(|old| !connectors.refreshed.contains(&old.source));
                    for row in rows {
                        self.connectors.retain(|old| old.key() != row.key());
                        self.connectors.push(row);
                    }
                }
                self.skills.listed(skills);
            }
            Answer::Skill(project, real, harness, done, read) if project == self.project => {
                self.skills.switched(real, harness, done, read);
            }
            Answer::Switch(project, id, on, result) if project == self.project => {
                self.pending.remove(&id);
                match result {
                    Ok(()) => {
                        if let Some(p) = self.plugins.iter_mut().find(|p| p.id == id) {
                            p.enabled = on;
                        }
                    }
                    Err(e) => self.notice = Some(e.0),
                }
            }
            Answer::Checked(project, name, status) if project == self.project => {
                self.checking.remove(&name.key());
                self.checks.insert(name.key(), status);
            }
            Answer::Listed(harness, project, read) if project == self.project => {
                if let Some(group) = self.others.iter_mut().find(|g| g.harness == harness) {
                    group.listed(read);
                }
            }
            Answer::Removed(project, spec, done) if project == self.project => {
                let group = self
                    .others
                    .iter_mut()
                    .find(|g| g.harness == Harness::Opencode);
                if let Some(message) = group.and_then(|g| g.removed(&spec, done)) {
                    self.notice = Some(message);
                }
            }
            Answer::Pane(result) => {
                self.pending.remove("pane");
                self.notice = Some(match result {
                    Ok(()) => {
                        "Claude opened beside the focused pane. Refresh after it closes.".into()
                    }
                    Err(e) => e.0,
                });
            }
            _ => {}
        }
    }
}
pub(super) fn act(root: &mut Root, click: Click) {
    let Some(project) = super::super::palette::project_dir(&root.layout) else {
        root.ext.claude.notice = Some("No focused project. Select a project first.".into());
        return;
    };
    let page = &mut root.ext.claude;
    if project != page.project {
        *page = Page {
            project: project.clone(),
            section: page.section,
            install: LineField::new(512),
            ..Page::default()
        };
        if !matches!(click, Click::Section(_)) {
            page.notice = Some("The project changed. Select a section to refresh.".into());
            return;
        }
    }
    match click {
        Click::Section(section) => {
            page.section = section;
            let mut asks = Vec::new();
            if section == 1 {
                page.claude_installed = other::installed("claude");
                for group in &mut page.others {
                    if group.start() {
                        asks.push(Work::List(group.harness, project.clone()));
                    }
                }
            }
            if section != 0 && !page.reading {
                page.reading = true;
                asks.push(Work::Read(project));
            }
            for work in asks {
                root.ext.ask(Ask::Claude(work));
            }
        }
        Click::Switch(id, true) => {
            page.confirm = Some(id);
        }
        Click::Switch(id, false) => send_switch(root, id, false),
        Click::Confirm => {
            if let Some(id) = page.confirm.take() {
                send_switch(root, id, true);
            }
        }
        Click::Cancel => page.confirm = None,
        Click::SkillArm(real, harness) => page.skills.armed = Some((real, harness)),
        Click::SkillCancel => page.skills.armed = None,
        Click::Skill(real, harness, on) => {
            if let Some(row) = page.skills.start(&real, harness) {
                let project = page.project.clone();
                root.ext.ask(Ask::Claude(Work::Skill(
                    project,
                    Box::new(row),
                    harness,
                    on,
                )));
            }
        }
        Click::Install => {
            let id = page.install.text().trim().to_string();
            launch(root, "plugin", "install", id);
        }
        Click::Check(id) => {
            if feed::valid_id(&id.claude_name).is_ok() && !page.checking.contains(&id.key()) {
                page.checking.insert(id.key());
                root.ext.ask(Ask::Claude(Work::Check(project, id)));
            }
        }
        Click::Login(id) => launch(root, "mcp", "login", id.claude_name),
        Click::Remove(spec) => page.remove_confirm = Some(spec),
        Click::RemoveCancel => page.remove_confirm = None,
        Click::RemoveConfirm => {
            let group = page
                .others
                .iter_mut()
                .find(|g| g.harness == Harness::Opencode);
            if let (Some(spec), Some(group)) = (page.remove_confirm.take(), group) {
                if group.removing.insert(spec.clone()) {
                    let project = page.project.clone();
                    root.ext.ask(Ask::Claude(Work::Remove(project, spec)));
                }
            }
        }
    }
}
fn send_switch(root: &mut Root, id: String, on: bool) {
    let page = &mut root.ext.claude;
    if page.pending.contains(&id) {
        return;
    }
    page.pending.insert(id.clone());
    let project = page.project.clone();
    root.ext.ask(Ask::Claude(Work::Switch(project, id, on)));
}
fn launch(root: &mut Root, group: &str, action: &str, id: String) {
    if let Err(e) = feed::valid_id(&id) {
        root.ext.claude.notice = Some(e.0);
        return;
    }
    if root.ext.claude.pending.contains("pane") {
        return;
    }
    let project = root.ext.claude.project.to_string_lossy().into_owned();
    let mut command = vec![
        "env".into(),
        "-C".into(),
        project,
        "claude".into(),
        group.into(),
        action.into(),
    ];
    if action != "list" {
        command.push(id);
    }
    root.ext.claude.pending.insert("pane".into());
    root.ext.ask(Ask::Claude(Work::Pane(
        command,
        root.layout.focus,
        root.session.clone(),
    )));
}
pub(super) fn button(
    root: &Root,
    cx: &mut Context<Root>,
    id: String,
    label: &str,
    click: Click,
) -> impl IntoElement {
    ui::button(
        gpui::SharedString::from(id),
        label.to_string(),
        if matches!(&click, Click::Section(i) if *i == root.ext.claude.section)
            || matches!(&click, Click::Confirm | Click::RemoveConfirm)
        {
            Button::Primary
        } else {
            Button::Quiet
        },
        &root.palette,
    )
    .on_click(super::on(Act::Claude(click), cx))
}
pub(super) fn sections(root: &Root, cx: &mut Context<Root>) -> Div {
    let mut out = div().flex().flex_row().gap_2().p_3();
    for (i, label) in ["Mods", "Plugins", "Connectors", "Skills"]
        .iter()
        .enumerate()
    {
        out = out.child(button(
            root,
            cx,
            format!("mods-section-{i}"),
            label,
            Click::Section(i),
        ));
    }
    out
}
pub(super) fn render(root: &Root, cx: &mut Context<Root>) -> Div {
    let page = &root.ext.claude;
    let p = root.palette;
    if !root.shot
        && super::super::palette::project_dir(&root.layout).as_ref() != Some(&page.project)
    {
        return div().p_3().child(ui::text(
            "The project changed. Select a section to refresh.",
            Role::Body,
            &p,
        ));
    }
    let mut out = div()
        .id("claude-mods-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_3()
        .gap_2();
    // The Skills section lists every harness, so it has its own header line.
    let claude_shown = page.section != 3 && (page.section != 1 || page.claude_installed);
    if page.section == 1 && claude_shown {
        out = out.child(ui::text("Claude", Role::Label, &p));
    }
    if claude_shown {
        out = out.child(ui::text(
            "Claude default account · project, user and plugin sources",
            Role::Meta,
            &p,
        ));
    }
    if page.reading && (claude_shown || page.section == 3) {
        out = out.child(ui::text("Reading…", Role::Meta, &p));
    }
    if let Some(message) = &page.notice {
        out = out.child(ui::text(message.clone(), Role::Body, &p));
    }
    let error = match page.section {
        1 => page.plugin_error.as_ref().filter(|_| claude_shown),
        2 => page.connector_error.as_ref(),
        _ => None,
    };
    if let Some(e) = error {
        let message = if page.section == 1 {
            load_error("claude plugin list --json", e, page.plugins.is_empty())
        } else {
            e.0.clone()
        };
        out = out.child(ui::text(message, Role::Body, &p).text_color(rgb(p.warn)));
    }
    out = match page.section {
        1 => {
            if claude_shown {
                out = render_plugins(root, cx, out);
            }
            harness::render(root, cx, &page.others, page.remove_confirm.as_deref(), out)
        }
        2 => render_connectors(root, cx, out),
        3 => skill_rows::render(root, cx, &page.skills, &page.project, out),
        _ => out,
    };
    div().flex().flex_col().flex_1().min_h_0().child(out)
}

/// The one sentence a failed plugin read shows.
pub(super) fn load_error(command: &str, error: &ReadFailed, nothing_listed: bool) -> String {
    let reason = error
        .0
        .strip_prefix(command)
        .map_or(error.0.as_str(), str::trim_start)
        .replace("gave no answer in ", "no answer in ");
    let reason = match reason
        .strip_prefix("no answer in ")
        .and_then(|r| r.strip_suffix('s'))
    {
        Some(secs) => format!("no answer in {secs} s"),
        None => reason,
    };
    if nothing_listed {
        format!("Could not load plugins ({reason}).")
    } else {
        format!("Could not refresh plugins ({reason}). Showing the last list.")
    }
}

fn render_plugins(root: &Root, cx: &mut Context<Root>, mut out: Stateful<Div>) -> Stateful<Div> {
    let page = &root.ext.claude;
    let p = root.palette;

    out = render_confirm(root, cx, out);
    let empty = page.install.text().is_empty();
    out = out.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div().flex_1().min_w_0().p_2().bg(rgb(p.raised)).child(
                    ui::text(
                        if empty {
                            "▏plugin@marketplace".to_string()
                        } else {
                            format!("{}▏", page.install.text())
                        },
                        Role::Body,
                        &p,
                    )
                    .text_color(rgb(if empty { p.muted } else { p.fg })),
                ),
            )
            .child(button(
                root,
                cx,
                "claude-install-submit".into(),
                "Install",
                Click::Install,
            )),
    );
    for (i, plugin) in page.plugins.iter().enumerate() {
        out = out.child(
            ui::row(named("claude-plugin", i), false, &p)
                .child(ui::text(
                    format!(
                        "{} · {} · {} · {}{}",
                        plugin.id,
                        plugin.version,
                        plugin.scope,
                        if plugin.enabled { "On" } else { "Off" },
                        page.counts
                            .get(&plugin.id)
                            .map(|count| format!(" · {count} skills"))
                            .unwrap_or_default()
                    ),
                    Role::Body,
                    &p,
                ))
                .child(button(
                    root,
                    cx,
                    format!("claude-switch-{i}"),
                    if page.pending.contains(&plugin.id) {
                        "Waiting…"
                    } else if plugin.enabled {
                        "Turn off"
                    } else {
                        "Turn on"
                    },
                    Click::Switch(plugin.id.clone(), !plugin.enabled),
                )),
        );
    }

    out
}

fn render_connectors(root: &Root, cx: &mut Context<Root>, mut out: Stateful<Div>) -> Stateful<Div> {
    let page = &root.ext.claude;
    let p = root.palette;

    for (i, connector) in page.connectors.iter().enumerate() {
        out = out.child(
            ui::row(named("claude-connector", i), false, &p)
                .child(ui::text(
                    format!(
                        "{} · {} · {}",
                        connector.name,
                        connector.source,
                        page.checks
                            .get(&connector.key())
                            .map(String::as_str)
                            .unwrap_or("Not checked")
                    ),
                    Role::Body,
                    &p,
                ))
                .child(button(
                    root,
                    cx,
                    format!("claude-check-{i}"),
                    if page.checking.contains(&connector.key()) {
                        "Checking…"
                    } else {
                        "Check"
                    },
                    Click::Check(connector.clone()),
                ))
                .when(
                    page.checks
                        .get(&connector.key())
                        .is_some_and(|state| state == "Needs sign-in"),
                    |row| {
                        row.child(button(
                            root,
                            cx,
                            format!("claude-login-{i}"),
                            "Sign in",
                            Click::Login(connector.clone()),
                        ))
                    },
                ),
        );
    }

    out
}

fn render_confirm(root: &Root, cx: &mut Context<Root>, mut out: Stateful<Div>) -> Stateful<Div> {
    let page = &root.ext.claude;
    let p = root.palette;

    if let Some(id) = &page.confirm {
        let source = page
            .plugins
            .iter()
            .find(|p| &p.id == id)
            .map(|p| p.scope.as_str())
            .unwrap_or("unknown");
        out = out.child(
            div()
                .p_3()
                .border_1()
                .border_color(rgb(p.warn))
                .child(ui::text(
                    format!("Turn on {id}? This plugin runs code. Source: {source}."),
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
                            "claude-confirm".into(),
                            "Turn on and let it run",
                            Click::Confirm,
                        ))
                        .child(button(
                            root,
                            cx,
                            "claude-cancel".into(),
                            "Cancel",
                            Click::Cancel,
                        )),
                ),
        );
    }

    out
}

pub(super) fn key(root: &mut Root, key: &Key, cx: &mut Context<Root>) -> bool {
    if key.cmd || key.ctrl || root.ext.claude.section != 1 {
        return false;
    }
    if root.ext.claude.remove_confirm.is_some() {
        if key.key == "escape" {
            act(root, Click::RemoveCancel);
        }
    } else if root.ext.claude.confirm.is_some() {
        match key.key {
            "enter" => return true,
            "escape" => act(root, Click::Cancel),
            _ => return true,
        }
    } else {
        let text = key.key_char;
        if let Edit::Submit = root.ext.claude.install.edit(key.key, text) {
            act(root, Click::Install);
        }
    }
    cx.notify();
    true
}

pub(super) fn seed(page: &mut super::Page, state: &str) {
    *page = super::Page::default();
    page.read = true;
    if state == "fno" {
        page.rows = super::feed::parse_installed(Ok(br#"{"packs":[{"pack_id":"demo-panels","mods":[{"id":"notes","title":"Review notes","kind":"feed","enabled":true,"summary":"Read the project review notes"}]}]}"#.to_vec())).unwrap_or_default();
    }
    if state == "layout" {
        page.rows = super::feed::parse_installed(Ok(br#"{"packs":[{"pack_id":"fno-panels","layouts":[{"id":"review-desk","title":"Review desk","enabled":true,"summary":"Caller stand-in beside the live review ledger"}]}]}"#.to_vec())).unwrap_or_default();
        page.selected = Some("fno-panels/review-desk".into());
    }
    if state == "shipped" {
        page.rows = super::feed::parse_installed(Ok(br#"{"packs":[{"pack_id":"demo-panels","mods":[{"id":"notes","title":"Review notes","kind":"feed","enabled":true,"summary":"Read the project review notes"}]}]}"#.to_vec())).unwrap_or_default();
        page.shipped = super::feed::parse_shipped(Ok(br#"{"shipped":[{"pack_id":"fno-panels","dir":"/demo/fno-panels","layouts":[{"id":"review-desk","title":"Review desk","enabled":false}]}]}"#.to_vec())).unwrap_or_default();
    }
    page.claude.plugins = feed::parse_plugins(br#"[{"id":"star-map@demo-market","version":"1.2.0","scope":"project","enabled":false,"installPath":"/demo"},{"id":"paper-notes@demo-market","version":"2.0.1","scope":"user","enabled":true,"installPath":"/demo"}]"#).unwrap_or_default();
    let demo = [
        (
            Harness::Codex,
            vec![
                ("desk-tools@demo-market", "1.4.0", true, None),
                ("slide-maker@demo-market", "0.9.2", false, None),
            ],
        ),
        (
            Harness::Opencode,
            vec![("tide-notes", "3.1.0", true, Some("tide-notes@latest"))],
        ),
    ];
    for (harness, rows) in demo {
        if let Some(group) = page.claude.others.iter_mut().find(|g| g.harness == harness) {
            group.installed = true;
            group.plugins = rows
                .into_iter()
                .map(|(name, version, enabled, remove)| OtherPlugin {
                    name: name.into(),
                    version: version.into(),
                    enabled,
                    remove: remove.map(String::from),
                })
                .collect();
        }
    }
    page.claude.section = match state {
        "connectors" | "sign-in" => 2,
        "skills" | "skills-failed" | "skills-limited" | "skills-empty" => 3,
        "fno" | "layout" | "shipped" => 0,
        _ => 1,
    };
    page.claude.connectors = vec![feed::Connector::new(
        "demo-calendar".into(),
        "project".into(),
    )];
    if page.claude.section == 3 {
        page.claude.project = PathBuf::from("/demo/shop");
        page.claude.skills = skill_rows::seed(state);
    }
    if state == "confirm" {
        page.claude.confirm = Some("star-map@demo-market".into());
    }
    if state == "failed" {
        page.claude.plugin_error = Some(ReadFailed(
            "claude plugin list --json gave no answer in 15s".into(),
        ));
    }
    if state == "sign-in" {
        page.claude.checks.insert(
            ("project".into(), "demo-calendar".into()),
            "Needs sign-in".into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_project_replies_and_failed_switches_keep_current_rows() {
        let mut outer = super::super::Page::default();
        seed(&mut outer, "plugins");
        let page = &mut outer.claude;
        page.project = PathBuf::from("/current");
        page.apply(Answer::Read(
            PathBuf::from("/previous"),
            Ok(Vec::new()),
            feed::ConnectorRead::default(),
            skills_feed::Read::default(),
        ));
        assert_eq!(page.plugins.len(), 2);
        // A skill switch that failed keeps the row and says why; a reply for
        // another project changes nothing.
        page.skills = skill_rows::seed("skills");
        let real = page.skills.read.rows.first().unwrap().real.clone();
        let claude = skills_feed::Harness::Claude;
        assert!(page.skills.start(&real, claude).is_some());
        assert!(page.skills.start(&real, claude).is_none());
        for project in ["/previous", "/current"] {
            page.apply(Answer::Skill(
                PathBuf::from(project),
                real.clone(),
                claude,
                Err(ReadFailed("still on".into())),
                skills_feed::Read::default(),
            ));
            assert_eq!(page.skills.failed.is_some(), project == "/current");
        }
        assert_eq!(page.skills.read.rows.len(), 6);
        assert!(page.skills.pending.is_empty());
        page.apply(Answer::Switch(
            PathBuf::from("/current"),
            "star-map@demo-market".into(),
            true,
            Err(ReadFailed("refused".into())),
        ));
        assert!(!page.plugins.first().unwrap().enabled);
        assert_eq!(page.notice.as_deref(), Some("refused"));
        page.apply(Answer::Read(
            PathBuf::from("/current"),
            Err(ReadFailed("timeout".into())),
            feed::ConnectorRead::default(),
            skills_feed::Read::default(),
        ));
        assert_eq!(page.plugins.len(), 2);
        assert_eq!(page.plugin_error, Some(ReadFailed("timeout".into())));
    }

    #[test]
    fn layout_state_seeds_an_enabled_selected_layout_row() {
        let mut outer = super::super::Page::default();
        seed(&mut outer, "layout");
        assert_eq!(outer.claude.section, 0);
        assert_eq!(outer.selected.as_deref(), Some("fno-panels/review-desk"));
        let (pack, component) = outer
            .rows
            .iter()
            .find(|(_, c)| c.id == "review-desk")
            .expect("review-desk row seeded");
        assert_eq!(pack, "fno-panels");
        assert!(component.enabled);
        assert!(component.kind.is_empty());
    }

    #[test]
    fn shipped_state_seeds_an_activate_row_with_everything_installed() {
        let mut outer = super::super::Page::default();
        seed(&mut outer, "shipped");
        assert_eq!(outer.claude.section, 0);
        assert!(outer.rows.iter().all(|(_, c)| c.enabled));
        let [shipped] = outer.shipped.as_slice() else {
            panic!("expected exactly one shipped pack");
        };
        assert_eq!(shipped.pack_id, "fno-panels");
    }
}
