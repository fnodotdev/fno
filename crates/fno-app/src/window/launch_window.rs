use super::*;

pub fn run(
    target: crate::link::Target,
    main: MainView,
    pinned: Option<SessionKey>,
    family: String,
    font_size: f32,
    restored: Option<crate::app_state::AppState>,
) {
    run_with_error(target, main, pinned, family, font_size, restored, None);
}

pub fn run_error(
    name: String,
    error: String,
    main: MainView,
    pinned: Option<SessionKey>,
    family: String,
    font_size: f32,
    restored: Option<crate::app_state::AppState>,
) {
    let target = crate::link::Target::Remote {
        host: fno::app_api::gateway_dial::PairedHost {
            name: name.clone(),
            host: name,
            port: 443,
            path: "/gateway".into(),
            gateway_public: [0; 32],
            device_private: [0; 32],
            session: restored
                .as_ref()
                .and_then(|s| s.remote_session.clone())
                .unwrap_or_else(|| "default".into()),
            paired_at: 0,
        },
        session: restored
            .as_ref()
            .and_then(|s| s.remote_session.clone())
            .unwrap_or_else(|| "default".into()),
    };
    run_with_error(
        target,
        main,
        pinned,
        family,
        font_size,
        restored,
        Some(error),
    );
}

fn run_with_error(
    target: crate::link::Target,
    main: MainView,
    pinned: Option<SessionKey>,
    family: String,
    font_size: f32,
    restored: Option<crate::app_state::AppState>,
    startup_error: Option<String>,
) {
    gpui_platform::application().run(move |cx: &mut App| {
        install_menus(cx);
        let window_bounds = initial_window_bounds(restored.as_ref(), cx);
        // The fold a quit left behind seeds the left pane; the exit paths
        // read the rest from the UiState global.
        let folds = restored
            .as_ref()
            .map(|s| s.folds.clone())
            .unwrap_or_default();
        let group_by = restored.as_ref().map(|s| s.group_by).unwrap_or_default();
        let right = restored
            .as_ref()
            .map(|s| s.right.clone())
            .unwrap_or_default();
        // The widths a previous run dragged; the constants stand in when the
        // state file carries none.
        let left_w = restored.as_ref().and_then(|s| s.left_w);
        let board_next_w = restored.as_ref().and_then(|s| s.board_next_w);
        let board_feed_w = restored.as_ref().and_then(|s| s.board_feed_w);
        // Where the exit paths write; a HOME-less environment saves nothing.
        let state_path = crate::app_state::state_path();
        let first_run = restored.is_none();
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                // The content runs under the title bar; the traffic lights
                // sit over the left pane, which pads its top for them.
                titlebar: Some(TitlebarOptions {
                    title: Some("fno".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.0), px(12.0))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                let metrics = launch_metrics(family, font_size, window);
                cx.new(|cx| {
                    let mut root = build_root(
                        &target,
                        main,
                        pinned.clone(),
                        folds.clone(),
                        group_by,
                        left_w,
                        board_next_w,
                        board_feed_w,
                        metrics,
                        startup_error.clone(),
                        window,
                        cx,
                    );
                    root.right.saved = right.clone();
                    // The exit paths read this snapshot; the mutation sites
                    // keep it current while the window lives.

                    cx.set_global(UiState {
                        remote_host: root.watching_host().map(str::to_owned),
                        remote_session: root.watching_host().map(|_| root.session.clone()),
                        view: main,
                        folds,
                        group_by,
                        left_w: root.left_w,
                        board_next_w: root.board_next_w,
                        board_feed_w: root.board_feed_w,
                        chat_key: pinned,
                        right,
                        path: state_path,
                    });
                    window.on_window_should_close(cx, |window, cx| {
                        persist_window_state(window, cx);
                        true
                    });
                    root.first_run = first_run;
                    window.focus(&root.focus, cx);
                    root.start_update(cx);
                    root
                })
            },
        );
        cx.spawn(async move |cx| {
            if let Err(e) = opened.await {
                eprintln!("fno-app: cannot open a window: {e}");
                cx.update(|cx| cx.quit());
                return;
            }
            cx.update(|cx| {
                cx.on_window_closed(|cx, _| cx.quit()).detach();
                cx.activate(true);
            });
        })
        .detach();
    });
}

fn launch_metrics(family: String, font_size: f32, window: &Window) -> Metrics {
    let font = font(family);
    let font_size = px(font_size);
    let text = window.text_system();
    let id = text.resolve_font(&font);
    let width = text
        .advance(id, font_size, 'm')
        .map(|s| s.width)
        .unwrap_or(font_size * 0.6);
    // Snap the cell to whole device pixels, so cell edges never
    // land between pixels and drift across a wide row.
    let scale = window.scale_factor();
    let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
    Metrics {
        font,
        font_size,
        cell: size(snap(width), snap(font_size * 1.25)),
    }
}

pub(super) fn build_root(
    target: &crate::link::Target,
    main: MainView,
    pinned: Option<SessionKey>,
    folds: HashSet<String>,
    group_by: GroupBy,
    left_w: Option<f32>,
    board_next_w: Option<f32>,
    board_feed_w: Option<f32>,
    metrics: Metrics,
    startup_error: Option<String>,
    window: &mut Window,
    cx: &mut Context<Root>,
) -> Root {
    let remote = target.remote_name().is_some();
    let build = root_constructor(target);
    let session = target.session().to_owned();
    let mut root = build(
        session.clone(),
        main,
        pinned,
        folds,
        group_by,
        left_w,
        board_next_w,
        board_feed_w,
        metrics,
        window,
        cx,
    );
    if remote {
        root.target = target.clone();
        if let Some(error) = startup_error {
            Root::start_services(&mut root, &session, window, cx);
            root.closed = Some(error.clone());
            root.open_hosts(cx);
            if let Some(hosts) = root.hosts.as_mut() {
                hosts.note = Some(error);
            }
        } else {
            Root::start(&mut root, &session, (0, 0), None, window, cx);
        }
    }
    root
}

pub(super) type RootConstructor = fn(
    String,
    MainView,
    Option<SessionKey>,
    HashSet<String>,
    GroupBy,
    Option<f32>,
    Option<f32>,
    Option<f32>,
    Metrics,
    &mut Window,
    &mut Context<Root>,
) -> Root;

pub(super) fn root_constructor(target: &crate::link::Target) -> RootConstructor {
    if target.remote_name().is_some() {
        Root::unstarted
    } else {
        Root::new
    }
}
