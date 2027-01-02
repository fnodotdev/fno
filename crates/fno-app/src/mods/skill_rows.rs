//! The Skills section of the Mods page: project and user skills, the folders
//! each one is in, and one on/off button per harness that reads it.

use super::claude::{button, Click};
use super::*;
use fno::app_api::skills_feed::{self as feed, Harness, Homes, Row, Scope, State};
use std::path::{Path, PathBuf};

/// Wide enough for the longest switch label, "OpenCode limited".
const CELL_W: f32 = 144.0;
/// A page with less room than this beside the sidebar puts the switches under
/// the text.
const STACK_BELOW: f32 = 840.0;

#[derive(Default)]
pub(super) struct Skills {
    pub(super) read: feed::Read,
    /// False until a first read lands.
    pub(super) loaded: bool,
    pub(super) pending: HashSet<(PathBuf, Harness)>,
    /// A limited skill's button was pressed and waits for the second press.
    pub(super) armed: Option<(PathBuf, Harness)>,
    pub(super) failed: Option<(PathBuf, String)>,
    /// The row last switched for OpenCode, which carries the reload hint.
    pub(super) reload: Option<PathBuf>,
}

pub(super) fn read(project: &Path) -> feed::Read {
    Homes::from_env()
        .map(|homes| feed::read(project, &homes))
        .unwrap_or_else(|| feed::Read {
            rows: Vec::new(),
            errors: vec!["HOME is not set".into()],
        })
}

/// Switch, then read every row again: two rows with one name move together.
pub(super) fn switch(
    project: &Path,
    row: &Row,
    harness: Harness,
    on: bool,
) -> (Result<(), ReadFailed>, feed::Read) {
    let done = match Homes::from_env() {
        Some(homes) => feed::switch(project, &homes, row, harness, on)
            .map(|_| ())
            .map_err(|e| ReadFailed(e.to_string())),
        None => Err(ReadFailed("HOME is not set".into())),
    };
    (done, read(project))
}

impl Skills {
    pub(super) fn listed(&mut self, read: feed::Read) {
        self.read = read;
        self.loaded = true;
    }

    /// A failed switch keeps the rows as they were and says why.
    pub(super) fn switched(
        &mut self,
        real: PathBuf,
        harness: Harness,
        done: Result<(), ReadFailed>,
        read: feed::Read,
    ) {
        self.pending.remove(&(real.clone(), harness));
        match done {
            Ok(()) => {
                self.listed(read);
                self.failed = None;
                if harness == Harness::Opencode {
                    self.reload = Some(real);
                }
            }
            Err(e) => self.failed = Some((real, e.0)),
        }
    }

    /// The row to send a switch for, once: `None` while one is out.
    pub(super) fn start(&mut self, real: &Path, harness: Harness) -> Option<Row> {
        let row = self.read.rows.iter().find(|r| r.real == real)?.clone();
        if !self.pending.insert((row.real.clone(), harness)) {
            return None;
        }
        self.armed = None;
        self.failed = None;
        Some(row)
    }

    /// Claude and OpenCode match a folder name, so a second file with the
    /// same one is switched with it. The harnesses that do, for this row.
    fn name_shared(&self, row: &Row) -> Vec<&'static str> {
        [Harness::Claude, Harness::Opencode]
            .into_iter()
            .filter(|harness| {
                let mine = row.names(*harness);
                self.read.rows.iter().any(|other| {
                    other.real != row.real
                        && other
                            .names(*harness)
                            .iter()
                            .any(|(_, n)| mine.iter().any(|(_, name)| name == n))
                })
            })
            .map(Harness::title)
            .collect()
    }
}

/// The folders a row is in; a linked skill says it is one copy.
fn folders(row: &Row) -> String {
    let mut parts: Vec<String> = row
        .entries
        .iter()
        .map(|e| {
            if e.name == row.name {
                e.folder.clone()
            } else {
                format!("{} as {}", e.folder, e.name)
            }
        })
        .collect();
    if parts.len() > 1 {
        parts.push("one shared copy".into());
    }
    parts.join(" · ")
}

pub(super) fn render(
    root: &Root,
    cx: &mut Context<Root>,
    skills: &Skills,
    project: &Path,
    mut out: Stateful<Div>,
) -> Stateful<Div> {
    let p = root.palette;
    out = out.child(ui::text(
        "New sessions use the change. A running Claude session does from its next message. Running Codex and OpenCode sessions keep the list they started with.",
        Role::Meta,
        &p,
    ));
    for error in &skills.read.errors {
        out = out.child(ui::text(error.clone(), Role::Body, &p).text_color(rgb(p.warn)));
    }
    if skills.loaded && skills.read.rows.is_empty() {
        out = out.child(ui::quiet("No project or user skills found.", &p));
    }
    let mut group = None;
    for (i, row) in skills.read.rows.iter().enumerate() {
        if group != Some(row.scope) {
            group = Some(row.scope);
            let title = match (row.scope, project.file_name()) {
                (Scope::Project, Some(dir)) => format!("Project · {}", dir.to_string_lossy()),
                (Scope::Project, None) => "Project".into(),
                (Scope::User, _) => "User".into(),
            };
            out = out.child(ui::section(title, &p));
        }
        out = out.child(render_row(root, cx, skills, i, row));
    }
    out
}

fn stacked(root: &Root) -> bool {
    f32::from(root.width) - root.left_w < STACK_BELOW
}

fn render_row(root: &Root, cx: &mut Context<Root>, skills: &Skills, i: usize, row: &Row) -> Div {
    let p = root.palette;
    let narrow = stacked(root);
    let note = |text: String, color: u32| ui::text(text, Role::Meta, &p).text_color(rgb(color));
    let mut words = div()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .min_w_0()
                .child(ui::text(row.name.clone(), Role::Name, &p).flex_none())
                .child(
                    ui::text(row.description.clone(), Role::Meta, &p)
                        .min_w_0()
                        .truncate(),
                ),
        )
        .child(ui::text(folders(row), Role::Meta, &p));
    let shared = skills.name_shared(row);
    if !shared.is_empty() {
        let turns = if shared.len() == 1 { "turns" } else { "turn" };
        words = words.child(note(
            format!(
                "Another skill has this name. {} {turns} off both.",
                shared.join(" and ")
            ),
            p.warn,
        ));
    }
    if let Some((_, reason)) = skills.failed.as_ref().filter(|(real, _)| *real == row.real) {
        words = words.child(note(reason.clone(), p.warn));
    }
    if skills.reload.as_ref() == Some(&row.real) {
        words = words.child(note(
            "If a running OpenCode server has not noticed, run `opencode reload`.".into(),
            p.muted,
        ));
    }
    if let Some((_, harness)) = skills.armed.as_ref().filter(|(real, _)| *real == row.real) {
        words = words.child(confirm_line(root, cx, i, &row.real, *harness));
    }
    let line = div()
        .w_full()
        .flex_none()
        .py_2()
        .flex()
        .gap_2()
        .border_b_1()
        .border_color(rgb(p.border));
    if narrow {
        let mut switches = div().flex().flex_row().flex_wrap().gap_2();
        for harness in Harness::ALL {
            if row.state(harness).is_some() {
                switches = switches.child(harness_cell(root, cx, skills, i, row, harness));
            }
        }
        return line.flex_col().child(words.w_full()).child(switches);
    }
    let mut line = line.flex_row().items_center().child(words.flex_1());
    for harness in Harness::ALL {
        let cell = harness_cell(root, cx, skills, i, row, harness);
        line = line.child(div().w(px(CELL_W)).flex_none().child(cell));
    }
    line
}

/// The second press a limited skill needs: turning it on drops the user's own
/// value.
fn confirm_line(
    root: &Root,
    cx: &mut Context<Root>,
    i: usize,
    real: &Path,
    harness: Harness,
) -> Div {
    let p = root.palette;
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .pt_1()
        .child(
            ui::text(
                format!(
                    "{} has a limited setting of yours. Turning it on removes it.",
                    harness.title()
                ),
                Role::Meta,
                &p,
            )
            .text_color(rgb(p.warn))
            // A full line of its own, or the sentence runs off a narrow page.
            .when(stacked(root), |d| d.w_full()),
        )
        .child(button(
            root,
            cx,
            format!("skill-on-{i}"),
            "Turn on",
            Click::Skill(real.to_path_buf(), harness, true),
        ))
        .child(button(
            root,
            cx,
            format!("skill-off-{i}"),
            "Turn off",
            Click::Skill(real.to_path_buf(), harness, false),
        ))
        .child(button(
            root,
            cx,
            format!("skill-cancel-{i}"),
            "Cancel",
            Click::SkillCancel,
        ))
}

/// One harness switch: empty when that harness does not read the skill.
fn harness_cell(
    root: &Root,
    cx: &mut Context<Root>,
    skills: &Skills,
    i: usize,
    row: &Row,
    harness: Harness,
) -> Div {
    let p = root.palette;
    let cell = div().flex_none().flex().flex_row();
    let Some(state) = row.state(harness) else {
        return cell;
    };
    let waiting = skills.pending.contains(&(row.real.clone(), harness));
    let (word, click) = match state {
        State::On => ("on", Click::Skill(row.real.clone(), harness, false)),
        State::Off => ("off", Click::Skill(row.real.clone(), harness, true)),
        State::Limited => ("limited", Click::SkillArm(row.real.clone(), harness)),
    };
    let label = if waiting {
        "Waiting…".to_string()
    } else {
        format!("{} {word}", harness.title())
    };
    let id = format!("skill-{}-{i}", harness.title());
    let pill = ui::button(gpui::SharedString::from(id), label, Button::Quiet, &p)
        .on_click(super::on(Act::Claude(click), cx));
    cell.child(if state == State::On {
        pill
    } else {
        pill.bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.border))
            .text_color(rgb(p.muted))
    })
}

fn demo_row(
    name: &str,
    description: &str,
    folders: &[(&str, Scope)],
    states: &[(Harness, State)],
) -> Row {
    let scope = folders.first().map_or(Scope::User, |f| f.1);
    Row {
        real: PathBuf::from(format!("/demo/{scope:?}/{name}/SKILL.md")),
        name: name.into(),
        front_name: None,
        description: description.into(),
        scope,
        entries: folders
            .iter()
            .map(|(folder, scope)| feed::Entry {
                name: name.into(),
                folder: (*folder).into(),
                scope: *scope,
                readers: if folder.contains(".claude") {
                    &[Harness::Claude, Harness::Opencode]
                } else if folder.contains(".agents") {
                    &[Harness::Codex, Harness::Opencode]
                } else {
                    &[Harness::Codex]
                },
            })
            .collect(),
        states: states.to_vec(),
        claude_off: Vec::new(),
    }
}

/// Sample rows for a shot: `skills`, `skills-failed`, `skills-limited` and
/// `skills-empty`.
pub(super) fn seed(state: &str) -> Skills {
    use Harness::{Claude, Codex, Opencode};
    use Scope::{Project, User};
    use State::{Limited, Off, On};
    let mut skills = Skills {
        loaded: true,
        ..Skills::default()
    };
    if state == "skills-empty" {
        return skills;
    }
    skills.read.rows = vec![
        demo_row(
            "deploy",
            "Ship the shop to staging",
            &[(".claude/skills", Project)],
            &[(Claude, On), (Opencode, On)],
        ),
        demo_row(
            "review-notes",
            "Summarize the review in this project",
            &[(".agents/skills", Project)],
            &[(Codex, Off), (Opencode, On)],
        ),
        demo_row(
            "asd-ste100",
            "Write in simplified technical English",
            &[
                ("~/.claude/skills", User),
                ("~/.agents/skills", User),
                ("~/.codex/skills", User),
            ],
            &[(Claude, On), (Codex, On), (Opencode, On)],
        ),
        demo_row(
            "caveman",
            "Talk short",
            &[("~/.claude/skills", User), ("~/.codex/skills", User)],
            &[(Claude, Off), (Codex, On), (Opencode, On)],
        ),
        demo_row(
            "deploy",
            "Ship anything",
            &[("~/.claude/skills", User)],
            &[(Claude, On), (Opencode, On)],
        ),
        demo_row(
            "pdf-forms",
            "Fill PDF forms",
            &[("~/.codex/skills", User)],
            &[(Codex, On)],
        ),
    ];
    let real = |i: usize| skills.read.rows.get(i).map(|r| r.real.clone());
    let (first, second, third, fourth) = (real(0), real(1), real(2), real(3));
    if state == "skills-failed" {
        skills.failed = first.map(|r| {
            (
                r,
                "still on: /demo/shop/.claude/settings.local.json decides it".into(),
            )
        });
        skills
            .read
            .errors
            .push("/demo/home/.agents/skills/old-link: points nowhere".into());
    }
    if state == "skills-limited" {
        if let Some(row) = skills.read.rows.get_mut(3) {
            row.states = vec![(Claude, Limited), (Codex, On), (Opencode, On)];
        }
        skills.armed = fourth.map(|r| (r, Claude));
        skills.pending.extend(third.map(|r| (r, Codex)));
        skills.reload = second;
    }
    skills
}
