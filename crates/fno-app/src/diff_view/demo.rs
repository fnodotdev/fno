//! The shot's diff view: the design's sample diff, comments and workers,
//! one state per picture. The diff goes through the real parser and the
//! states through the real store. Paint only; the live app never calls it.

use gpui::{px, Context, ListOffset};

use super::rows::Row;
use super::select::{Composer, Sel};
use super::{land, sync, DiffView};
use crate::diff_notes::{DiffId, NoteState, Spot};
use crate::feedback::End;
use crate::link::Layout;
use crate::right_pane::{demo_seat, parse_diff, DiffLine, FileDiff};
use crate::window::{MainView, Root};
use crate::DiffShot;
use fno::proto::chat_event::SessionKey;
use fno::proto::{AgentBadge, AgentRow};
use fno::tree::Rect;

const DIFF: &str = include_str!("demo.diff");

const FIRST: &str =
    "Keep `deleted` readable in the message. The worker must know a removed line from a live one.";
const SECOND: &str = "deliver_feedback needs the pane and the link. This call will not compile.";

/// The files the many-files picture adds.
const MORE: [&str; 12] = [
    "crates/fno-app/src/keys.rs",
    "crates/fno-app/src/ui.rs",
    "crates/fno-app/src/palette.rs",
    "crates/fno-app/src/chat/field.rs",
    "crates/fno-app/src/chat/mod.rs",
    "crates/fno-app/src/shot.rs",
    "crates/fno-app/src/inbox.rs",
    "crates/fno-app/src/goto.rs",
    "crates/fno/src/cli_args.rs",
    "crates/fno/src/mux/app_cli.rs",
    "docs/HARNESSES.md",
    "docs/style-rules.md",
];

fn many_files() -> String {
    let mut out = DIFF.to_string();
    out.push_str("diff --git a/crates/fno-app/Cargo.lock b/crates/fno-app/Cargo.lock\n");
    out.push_str("--- a/crates/fno-app/Cargo.lock\n+++ b/crates/fno-app/Cargo.lock\n");
    out.push_str("@@ -1,180 +1,212 @@\n");
    out.push_str(&"-checksum = \"old\"\n".repeat(180));
    out.push_str(&"+checksum = \"new\"\n".repeat(212));
    for (i, path) in MORE.iter().enumerate() {
        let at = 10 + i * 7;
        out.push_str(&format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n\
             @@ -{at},3 +{at},3 @@ mod\n use super::palette::Palette;\n-use super::ui;\n\
             +use super::ui::{{self, Role}};\n use gpui::div;\n"
        ));
    }
    out
}

fn lines(files: &[FileDiff], s: Spot) -> Vec<DiffLine> {
    let hunk = files.get(s.file).and_then(|f| f.hunks.get(s.hunk));
    let run = hunk.and_then(|h| h.lines.get(s.from..=s.to));
    run.unwrap_or_default().to_vec()
}

fn spot(file: usize, hunk: usize, from: usize, to: usize) -> Spot {
    Spot {
        file,
        hunk,
        from,
        to,
    }
}

/// One comment to seed: its lines, its words, its state.
type Seeded = (Spot, &'static str, NoteState);

/// The comments a state starts with.
fn seeds(shot: DiffShot) -> Vec<Seeded> {
    use DiffShot as S;
    let first = (spot(0, 0, 5, 7), FIRST, NoteState::Queued);
    let second = (spot(1, 0, 2, 3), SECOND, NoteState::Queued);
    let third = (spot(1, 1, 2, 4), "", NoteState::Queued);
    let draft = (
        spot(1, 0, 3, 3),
        "Does this still take the image?",
        NoteState::Draft,
    );
    match shot {
        S::Rest | S::Hover | S::Range | S::Hunk | S::NoChange | S::Reading | S::LongLines => {
            vec![]
        }
        S::CommentOpen | S::Saved | S::LinesChanged | S::FileGone => vec![first],
        S::Edit | S::Deleted => vec![first, second],
        S::Draft => vec![first, draft],
        _ => vec![first, second, third],
    }
}

/// Seat the diff view on the shot's session in one state.
pub(crate) fn demo(root: &mut Root, shot: DiffShot, session: &str, cx: &mut Context<Root>) {
    let key = SessionKey {
        harness: "claude".into(),
        session_id: session.into(),
        subagent: None,
    };
    root.pinned = Some(key.clone());
    let id = DiffId {
        key,
        cwd: "checkout".into(),
    };
    let mut view = DiffView::new(id.clone(), MainView::Chat);
    view.shot = Some(shot);
    view.reading = shot == DiffShot::Reading;
    root.diff = Some(view);
    let files = match shot {
        DiffShot::Reading => return,
        DiffShot::NoChange => Vec::new(),
        DiffShot::ManyFiles | DiffShot::Folded => parse_diff(&many_files()),
        _ => parse_diff(DIFF),
    };
    let mut ids = Vec::new();
    for (at, text, state) in seeds(shot) {
        let path = files.get(at.file).map(|f| f.path.clone());
        let path = path.unwrap_or_default();
        let store = &mut root.review.store;
        ids.push(store.add(&id, path, lines(&files, at), text.into(), state));
    }
    seed_strays(root, shot, &id);
    if shot == DiffShot::Sent {
        for note in &ids {
            if let Some(n) = root.review.store.note_mut(&id, *note) {
                n.state = NoteState::Sent { to: "demo".into() };
            }
        }
    }
    let writing = lines(&files, spot(1, 0, 2, 3));
    land(root, Ok(files), cx);
    seed_view(root, shot, writing, &ids);
    let end = match shot {
        DiffShot::Sent => Some(End::Sent),
        DiffShot::Refused => Some(End::Refused("busy: relay".into())),
        DiffShot::NotSubmitted => Some(End::NotSubmitted),
        DiffShot::NotConfirmed => Some(End::NotConfirmed),
        _ => None,
    };
    if shot == DiffShot::Sending || end.is_some() {
        root.seed_shot_send(id, ids, end);
    }
    sync(root);
    seed_scroll(root, shot);
}

/// The comments whose lines or whose file a refresh took away.
fn seed_strays(root: &mut Root, shot: DiffShot, id: &DiffId) {
    let (path, no, code, text) = match shot {
        DiffShot::LinesChanged => (
            "crates/fno-app/src/feedback.rs",
            20,
            "    pub fn clear(&mut self) {",
            "Clear only what the server confirmed.",
        ),
        DiffShot::FileGone => (
            "crates/fno-app/src/old_queue.rs",
            8,
            "pub mod selected;",
            "Is this module still used?",
        ),
        _ => return,
    };
    let line = DiffLine::Add {
        no,
        text: code.into(),
    };
    let store = &mut root.review.store;
    store.add(id, path.into(), vec![line], text.into(), NoteState::Queued);
}

/// What the user holds in the view: a selection, the open field, a menu.
fn seed_view(root: &mut Root, shot: DiffShot, writing: Vec<DiffLine>, ids: &[u64]) {
    let Some(v) = root.diff.as_mut() else {
        return;
    };
    match shot {
        DiffShot::Hover => v.hover = Some((1, 0, 3)),
        DiffShot::Range => v.sel = Some(Sel::over(spot(0, 0, 3, 7))),
        DiffShot::Hunk => v.sel = Some(Sel::over(spot(0, 1, 0, 9))),
        DiffShot::LongLines => v.sel = Some(Sel::over(spot(2, 0, 3, 3))),
        DiffShot::CommentOpen => {
            v.sel = Some(Sel::over(spot(1, 0, 2, 3)));
            let path = "crates/fno-app/src/window.rs".to_string();
            v.composer = Some(Composer::new(None, path, writing, SECOND));
        }
        DiffShot::Edit => {
            let first = ids.first().copied();
            let note = first.and_then(|n| root.review.store.note(&v.id, n));
            v.composer =
                note.map(|n| Composer::new(Some(n.id), n.path.clone(), n.lines.clone(), &n.text));
        }
        DiffShot::Deleted => {
            let last = ids.last().copied();
            v.undo = last.and_then(|n| root.review.store.take(&v.id, n));
        }
        DiffShot::Picker => v.picker = Some(0),
        _ => {}
    }
}

/// Put what the picture is about in view, at both window sizes.
fn seed_scroll(root: &mut Root, shot: DiffShot) {
    let Some(v) = root.diff.as_ref() else {
        return;
    };
    let about = |r: &Row| match shot {
        DiffShot::CommentOpen => *r == Row::Composer,
        DiffShot::Draft | DiffShot::Hover => *r == Row::Line((1, 0, 3)),
        DiffShot::FileGone => matches!(r, Row::Gone(_)),
        DiffShot::Folded => matches!(r, Row::Lineless(5)),
        _ => false,
    };
    if shot == DiffShot::LongLines {
        v.scroll_to_file(2);
    } else if let Some(ix) = v.rows.iter().position(about) {
        v.list.scroll_to(ListOffset {
            item_ix: ix.saturating_sub(14),
            offset_in_item: px(0.0),
        });
    }
}

/// Give the shot world's roster the design's four workers. The world has
/// one pane, so the others get a seat that no frame draws.
pub(crate) fn demo_roster(root: &Root, l: &mut Layout) {
    let Some((v, shot)) = root.diff.as_ref().and_then(|v| Some((v, v.shot?))) else {
        return;
    };
    let session = v.id.key.session_id.as_str();
    demo_seat(&mut l.agents, session);
    let is_demo = |a: &&mut AgentRow| a.harness_session_id.as_deref() == Some(session);
    let Some(demo) = l.agents.iter_mut().find(is_demo) else {
        return;
    };
    demo.name = "demo".into();
    demo.badge = Some(AgentBadge::Working);
    let (squad, pane) = (demo.squad, demo.pane_id);
    if shot == DiffShot::WorkerGone {
        l.panes.retain(|(id, _)| Some(*id) != pane);
    }
    let seat = Rect {
        x: 0,
        y: 0,
        rows: 24,
        cols: 80,
    };
    let others = [
        ("seat-dem", "codex", true),
        ("docs-pass", "claude", true),
        ("review-2", "opencode", false),
    ];
    for (i, (name, harness, open)) in others.into_iter().enumerate() {
        let pane = 9_000 + i as u64;
        if open {
            l.panes.push((pane, seat));
        }
        l.agents.push(AgentRow {
            name: name.into(),
            harness: Some(harness.into()),
            harness_session_id: Some(format!("demo-{name}")),
            pane_id: open.then_some(pane),
            squad,
            ..AgentRow::default()
        });
    }
}
