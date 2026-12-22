//! The window state the exit paths persist and the frame a launch reopens
//! at: the live snapshot the mutation sites keep, and its round trip
//! through the state file.

use std::collections::HashSet;
use std::path::PathBuf;

use gpui::{point, px, size, App, Bounds, Global, Window, WindowBounds};

use super::app_state::GroupBy;
use super::right_pane;
use super::window::{MainView, Root};
use fno::proto::chat_event::SessionKey;

/// The UI state the exit paths persist. The mutation sites below keep it
/// current, and both quit paths, the quit shortcut and the red close
/// button, write it beside the window's live frame to the state file.
pub(super) struct UiState {
    pub(super) remote_host: Option<String>,
    pub(super) remote_session: Option<String>,
    pub(super) view: MainView,
    pub(super) folds: HashSet<String>,
    pub(super) group_by: GroupBy,
    pub(super) left_w: f32,
    pub(super) board_next_w: f32,
    pub(super) board_feed_w: f32,
    pub(super) chat_key: Option<SessionKey>,
    pub(super) right: right_pane::Saved,
    pub(super) path: Option<PathBuf>,
}

impl Global for UiState {}

/// Copy the live UI state into the global the exit paths read.
pub(super) fn record_ui_state(root: &Root, cx: &mut App) {
    // The global is set when the window opens in the attach path, and
    // every mutation site runs after that. The shot window sets none,
    // so its chat mutations skip the snapshot: nothing persists a
    // shot's state.
    if cx.try_global::<UiState>().is_none() {
        return;
    }
    let ui = cx.global_mut::<UiState>();
    ui.remote_host = root.watching_host().map(str::to_owned);
    ui.remote_session = root
        .watching_host()
        .map(|_| root.target.session().to_owned());
    ui.view = root.main;
    ui.folds = root.folds.clone();
    ui.group_by = root.group_by;
    ui.left_w = root.left_w;
    ui.board_next_w = root.board_next_w;
    ui.board_feed_w = root.board_feed_w;
    ui.chat_key = root.chat.key.clone();
    ui.right = root.right.saved.clone();
}

/// Write the state file from the global plus the window's live frame.
/// Best-effort: a failed write never blocks quitting.
pub(super) fn persist_window_state(window: &Window, cx: &mut App) {
    let Some(ui) = cx.try_global::<UiState>() else {
        return;
    };
    let Some(path) = ui.path.as_ref() else {
        return;
    };
    let (mode, bounds) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (super::app_state::SavedMode::Windowed, b),
        WindowBounds::Maximized(b) => (super::app_state::SavedMode::Maximized, b),
        WindowBounds::Fullscreen(b) => (super::app_state::SavedMode::Fullscreen, b),
    };
    let state = super::app_state::AppState {
        remote_host: ui.remote_host.clone(),
        remote_session: ui.remote_session.clone(),
        version: super::app_state::STATE_VERSION,
        view: ui.view,
        bounds: super::app_state::SavedBounds {
            mode,
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            w: f32::from(bounds.size.width),
            h: f32::from(bounds.size.height),
        },
        pinned: ui.chat_key.clone(),
        folds: ui.folds.clone(),
        group_by: ui.group_by,
        right: ui.right.clone(),
        left_w: Some(ui.left_w),
        board_next_w: Some(ui.board_next_w),
        board_feed_w: Some(ui.board_feed_w),
    };
    if let Err(e) = super::app_state::save(path, &state) {
        eprintln!("fno-app: window state save failed: {e}");
    }
}

/// The frame the window opens at: the saved frame when it still intersects
/// a display, else the centered default. A monitor unplugged since the last
/// quit cannot park the window off-screen.
pub(super) fn initial_window_bounds(
    restored: Option<&super::app_state::AppState>,
    cx: &mut App,
) -> WindowBounds {
    let displays: Vec<(f32, f32, f32, f32)> = cx
        .displays()
        .iter()
        .map(|d| {
            let b = d.bounds();
            (
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height),
            )
        })
        .collect();
    let restored_frame =
        restored.and_then(|s| super::app_state::clamp_to_displays(&s.bounds, &displays));
    let bounds = match restored_frame {
        Some(b) => Bounds {
            origin: point(px(b.x), px(b.y)),
            size: size(px(b.w), px(b.h)),
        },
        None => Bounds::centered(None, size(px(1360.0), px(840.0)), cx),
    };
    match restored_frame.map(|b| b.mode) {
        Some(super::app_state::SavedMode::Maximized) => WindowBounds::Maximized(bounds),
        Some(super::app_state::SavedMode::Fullscreen) => WindowBounds::Fullscreen(bounds),
        _ => WindowBounds::Windowed(bounds),
    }
}
