//! The macOS desktop app. With no mux server running, it offers to start one.

use clap::Parser;

/// Attach to a running fno mux session in a native window.
#[derive(Parser)]
#[command(name = "fno-app", version)]
struct Args {
    /// The mux session to attach to (default: FNO_SERVER, then `default`).
    #[arg(long)]
    session: Option<String>,
    /// Watch a paired remote host.
    #[arg(long)]
    remote: Option<String>,
    /// The terminal font family. Overrides `app.font` in the global
    /// config, which the Settings page writes.
    #[arg(long)]
    font: Option<String>,
    /// The terminal font size in points. Overrides `app.font_size`.
    #[arg(long)]
    font_size: Option<f32>,
    /// Attach with no window, print `attached session=<s> panes=<n> frames=<m>`
    /// and `agents=<n> questions=<m> seats=<k>`, and exit.
    #[arg(long)]
    probe: bool,
    /// The view the window opens on. Without it, the saved view restores.
    #[arg(long, value_enum)]
    mode: Option<fno_app::MainView>,
    /// Show this session's chat instead of the focused agent's:
    /// `<harness>:<id|newest>` (claude, codex, opencode, pi, omp or
    /// footnote; fnh is an alias), a bare session id
    /// (the transcript carrying it names the harness), or `newest` (claude:
    /// the newest transcript in the current project, ranked by session
    /// start; codex: the newest in its sessions tree). With --probe, print
    /// `chat_events=<n> session=<id>` and exit.
    #[arg(long)]
    chat: Option<String>,
    /// One offscreen demo shot: render --shot-mode in --shot-theme and
    /// write --shot-out, then exit. Never opens a window on any display.
    #[arg(long, requires = "shot_out")]
    shot: bool,
    /// png path for --shot.
    #[arg(long = "shot-out")]
    shot_out: Option<String>,
    /// Palette --shot paints: dark (default) or light.
    #[arg(long = "shot-theme", value_parser = ["dark", "light"], default_value = "dark")]
    shot_theme: String,
    /// View --shot renders (default: the command center board).
    #[arg(long = "shot-mode", value_enum)]
    shot_mode: Option<ShotView>,
    /// Find-bar state --shot paints over the chat view: `bar` opens the
    /// bar with a query typed through the real key path; `chords` also
    /// forces the cmd-held hint.
    #[arg(long = "shot-find", value_enum)]
    shot_find: Option<ShotFind>,
    /// Window-relative X,Y in logical points the shot clicks through a
    /// posted mouse event before the capture.
    #[arg(long = "shot-tap", value_name = "X,Y")]
    shot_tap: Option<String>,
    /// Overlay --shot opens through its real code path before the capture.
    #[arg(long = "shot-ui", value_enum)]
    shot_ui: Option<ShotUi>,
    /// Settings-panel state --shot paints: `panel` opens the panel,
    /// `filter` types `alert` through the real field, `page` opens the
    /// Theme choice page through real Enter, `machines` rests on the
    /// Machines section, `add` opens its empty Add field,
    /// `add-refused` submits a host the section already lists, and
    /// `updates` rests on the Updates section.
    #[arg(long = "shot-settings", value_enum)]
    shot_settings: Option<ShotSettings>,
    /// Update card state --shot paints: `ready` is the Restart card,
    /// `notes` the release notes of a build just installed.
    #[arg(long = "shot-update", value_enum, hide = true)]
    shot_update: Option<ShotUpdate>,
    /// Hold the composited shot window up for a foreign capturer
    /// instead of capturing. Diagnostic.
    #[arg(long = "shot-hold", hide = true)]
    shot_hold: bool,
    /// Open the answer sheet on the newest question: the sheet proof.
    #[arg(long = "shot-sheet", hide = true)]
    shot_sheet: bool,
    /// Open the connect-a-host step: the hosts proof.
    #[arg(long = "shot-hosts", hide = true)]
    shot_hosts: bool,
    /// Draw the footer's computer mark instead of the globe: the icon
    /// variant shot. Shot-only.
    #[arg(long = "shot-host-icon-computer", hide = true)]
    shot_host_icon_computer: bool,
    /// The chat pane keeps its empty start view for the frame, whatever
    /// the world's focus carries. Shot-only.
    #[arg(long = "shot-empty-chat", hide = true)]
    shot_empty_chat: bool,
    /// Cmd held: the rows and the start view show their cmd hints.
    /// Shot-only.
    #[arg(long = "shot-cmd", hide = true)]
    shot_cmd: bool,
    /// Text typed into the start composer (or the chat composer when the
    /// pane has a session) before the frame. Shot-only.
    #[arg(long = "shot-draft", hide = true)]
    shot_draft: Option<String>,
    /// Harness the start composer shows picked. Shot-only.
    #[arg(long = "shot-harness", hide = true)]
    shot_harness: Option<String>,
    /// First-run state --shot paints: `key-card` is the empty start view
    /// on a first launch, `no-server` is the offer to start the mux.
    #[arg(long = "shot-first-run", value_enum, hide = true)]
    shot_first_run: Option<ShotFirstRun>,
    /// Seat the diff view's demo state (with `--shot-mode diff`).
    /// Shot-only.
    #[arg(long = "shot-diff", hide = true)]
    shot_diff: bool,
    /// Let --shot drive the session: its attach births a workspace with a
    /// shell, and its keystrokes reach it. Only for a world the caller built
    /// and tears down; any other shot is an observer.
    #[arg(long = "shot-own-world", hide = true)]
    shot_own_world: bool,
    /// Keys typed into the focused pane at full width before the capture;
    /// `\n` is Enter. The frame waits for the pane's output to go quiet.
    /// Needs --shot-own-world.
    #[arg(long = "shot-keys", hide = true, requires = "shot_own_world")]
    shot_keys: Option<String>,
    /// The shot window's size in points. Shot-only.
    #[arg(long = "shot-size", value_name = "WxH", value_parser = parse_size, default_value = "1360x840", hide = true)]
    shot_size: (f32, f32),
    /// HQ state --shot opens. Shot-only.
    #[arg(long = "shot-hq", value_enum, hide = true)]
    shot_hq: Option<fno_app::HqShot>,
    /// Paint a sample fleet of this many agents. Shot-only.
    #[arg(long = "shot-agents", hide = true)]
    shot_agents: Option<usize>,
    /// The chat composer's last-send state the frame seeds: `sending`,
    /// `sent`, `pasted` (a delivered paste fallback), or `refused`.
    /// Shot-only.
    #[arg(long = "shot-mail", value_enum, hide = true)]
    shot_mail: Option<ShotMail>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Print this build's version and source revision, then exit.
    Version {
        /// One JSON object: `fno doctor` compares its `crates_rev` with
        /// the source checkout.
        #[arg(long)]
        json: bool,
    },
}

/// The revision fields come from the linked fno library: its build script
/// bakes them from the same checkout this binary is built in, so fno-app
/// needs no build script of its own.
fn version_json() -> serde_json::Value {
    let mut v = fno::version::version_json();
    if let Some(map) = v.as_object_mut() {
        map.insert("package".into(), env!("CARGO_PKG_VERSION").into());
    }
    v
}

/// The --shot-first-run values.
#[derive(clap::ValueEnum, Clone)]
enum ShotFirstRun {
    /// The empty start view with the splash mark and the key card.
    KeyCard,
    /// No mux server answers: the offer to start one.
    NoServer,
}

/// The --shot-mode values. The kebab spellings mirror MainView.
#[derive(clap::ValueEnum, Clone)]
enum ShotView {
    /// The focused agent's conversation
    Chat,
    /// The server's panes
    Terminal,
    /// The command center board
    Orchestration,
    /// The mods and layouts feed
    Mods,
    /// The inbox
    Inbox,
    /// One session's diff with its line comments
    Diff,
}

impl ShotView {
    fn into_main(self) -> fno_app::MainView {
        match self {
            ShotView::Chat => fno_app::MainView::Chat,
            ShotView::Terminal => fno_app::MainView::Terminal,
            ShotView::Orchestration => fno_app::MainView::Orchestration,
            ShotView::Mods => fno_app::MainView::Mods,
            ShotView::Inbox => fno_app::MainView::Inbox,
            ShotView::Diff => fno_app::MainView::Diff,
        }
    }
}

/// The --shot-update values.
#[derive(clap::ValueEnum, Clone)]
enum ShotUpdate {
    /// The Restart card for a staged build.
    Ready,
    /// The release notes card of a build just installed.
    Notes,
}

/// The --shot-mail values: the four chat-composer send states.
#[derive(clap::ValueEnum, Clone)]
enum ShotMail {
    Sending,
    Sent,
    /// A delivered paste fallback: mail was refused, but the pane got it.
    Pasted,
    Refused,
}

fn into_mail_shot(m: ShotMail) -> fno_app::MailShot {
    match m {
        ShotMail::Sending => fno_app::MailShot::Sending,
        ShotMail::Sent => fno_app::MailShot::Sent,
        ShotMail::Pasted => fno_app::MailShot::Pasted,
        ShotMail::Refused => fno_app::MailShot::Refused,
    }
}

/// The --shot-find values.
#[derive(clap::ValueEnum, Clone)]
enum ShotFind {
    /// The bar open, hint at rest.
    Bar,
    /// The bar open, cmd-held hint forced.
    Chords,
}

/// Parse the --shot-tap X,Y pair.
fn parse_point(s: &str) -> Option<(f64, f64)> {
    let (x, y) = s.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Parse the --shot-size WxH pair.
fn parse_size(s: &str) -> Result<(f32, f32), std::num::ParseFloatError> {
    let (w, h) = s.split_once('x').unwrap_or((s, ""));
    Ok((w.parse()?, h.parse()?))
}

/// The --shot-ui values.
#[derive(clap::ValueEnum, Clone)]
enum ShotUi {
    RemoteHosts,
    RemoteRemove,
    RemoteRemoved,
    RemoteRefused,
    RemoteGone,
    RemoteCode,
    RemoteChat,
    RemoteTerminal,
    RemoteOldServer,
    RemoteReconnect,
    /// The first agent's row menu, opened as a right-click opens it.
    RowMenu,
    /// The same menu for an agent that carries a node.
    RowMenuNode,
    /// The first tab's in-place rename field.
    TabRename,
    /// The back-to-live pill, as a scrolled-back pane shows it.
    Scrolled,
    /// The demo row's read-only PR sheet, as an alt-click opens it.
    PrSheet,
}

/// The --shot-settings values.
#[derive(clap::ValueEnum, Clone)]
enum ShotSettings {
    /// The open panel.
    Panel,
    /// The panel with `alert` typed.
    Filter,
    /// The Theme choice page open.
    Page,
    /// The Machines section, each configured host answered.
    Machines,
    /// The Machines Add field open and empty: its placeholder and keys.
    Add,
    /// The Add field refusing a host already listed.
    AddRefused,
    /// The Updates section: the version row and what this build's
    /// updater does.
    Updates,
}

/// `fno-app version`: the crate version and the revision it was built from.
fn print_version(json: bool) {
    #[derive(serde::Deserialize)]
    struct Stamp {
        crates_rev: String,
        dirty: bool,
    }
    let v = version_json();
    if json {
        println!("{v}");
        return;
    }
    let line = match serde_json::from_value::<Stamp>(v) {
        Ok(s) => {
            let dirty = if s.dirty { "-dirty" } else { "" };
            let rev = s.crates_rev.get(..12).unwrap_or(&s.crates_rev);
            format!("{rev}{dirty}")
        }
        Err(_) => "unknown".to_string(),
    };
    println!("fno-app {} ({line})", env!("CARGO_PKG_VERSION"));
}

fn main() {
    let args = Args::parse();
    if let Some(Command::Version { json }) = &args.command {
        print_version(*json);
        return;
    }
    if args.shot_host_icon_computer {
        fno_app::set_computer_icon();
    }
    let shot = if args.shot {
        let Some(out) = args.shot_out else {
            eprintln!("fno-app: --shot needs --shot-out <png path>");
            std::process::exit(2);
        };
        Some(fno_app::ShotOptions {
            session: args.session.clone(),
            own_world: args.shot_own_world,
            chat: args.chat.clone(),
            // A shot pins its own face: the shot path reads no config, so
            // the flag (or the default) decides and a run is repeatable.
            font: args.font.clone().unwrap_or_else(|| "SF Mono".to_string()),
            font_size: args.font_size.unwrap_or(13.0),
            out: std::path::PathBuf::from(out),
            theme: args.shot_theme,
            mode: args.shot_mode.map(ShotView::into_main),
            find: args.shot_find.map(|f| match f {
                ShotFind::Bar => fno_app::FindShot::Bar,
                ShotFind::Chords => fno_app::FindShot::Chords,
            }),
            tap: args.shot_tap.as_deref().and_then(parse_point),
            ui: args.shot_ui.map(|u| match u {
                ShotUi::RemoteHosts => fno_app::UiShot::RemoteHosts,
                ShotUi::RemoteRemove => fno_app::UiShot::RemoteRemove,
                ShotUi::RemoteRemoved => fno_app::UiShot::RemoteRemoved,
                ShotUi::RemoteRefused => fno_app::UiShot::RemoteRefused,
                ShotUi::RemoteGone => fno_app::UiShot::RemoteGone,
                ShotUi::RemoteCode => fno_app::UiShot::RemoteCode,
                ShotUi::RemoteChat => fno_app::UiShot::RemoteChat,
                ShotUi::RemoteTerminal => fno_app::UiShot::RemoteTerminal,
                ShotUi::RemoteOldServer => fno_app::UiShot::RemoteOldServer,
                ShotUi::RemoteReconnect => fno_app::UiShot::RemoteReconnect,
                ShotUi::RowMenu => fno_app::UiShot::RowMenu,
                ShotUi::RowMenuNode => fno_app::UiShot::RowMenuNode,
                ShotUi::TabRename => fno_app::UiShot::TabRename,
                ShotUi::Scrolled => fno_app::UiShot::Scrolled,
                ShotUi::PrSheet => fno_app::UiShot::PrSheet,
            }),
            settings: args.shot_settings.map(|s| match s {
                ShotSettings::Panel => fno_app::SettingsShot::Panel,
                ShotSettings::Filter => fno_app::SettingsShot::Filter,
                ShotSettings::Page => fno_app::SettingsShot::Page,
                ShotSettings::Machines => fno_app::SettingsShot::Machines,
                ShotSettings::Add => fno_app::SettingsShot::Add,
                ShotSettings::AddRefused => fno_app::SettingsShot::AddRefused,
                ShotSettings::Updates => fno_app::SettingsShot::Updates,
            }),
            update: args.shot_update.map(|u| match u {
                ShotUpdate::Ready => fno_app::UpdateShot::Ready,
                ShotUpdate::Notes => fno_app::UpdateShot::Notes,
            }),
            hold: args.shot_hold,
            sheet: args.shot_sheet,
            hosts: args.shot_hosts,
            empty_chat: args.shot_empty_chat,
            cmd: args.shot_cmd,
            draft: args.shot_draft,
            harness: args.shot_harness,
            keys: args.shot_keys,
            size: args.shot_size,
            hq: args.shot_hq,
            agents: args.shot_agents,
            mail: args.shot_mail.map(into_mail_shot),
            first_run: args.shot_first_run.map(|f| match f {
                ShotFirstRun::KeyCard => fno_app::FirstRunShot::KeyCard,
                ShotFirstRun::NoServer => fno_app::FirstRunShot::NoServer,
            }),
            diff: args.shot_diff,
        })
    } else {
        None
    };
    std::process::exit(fno_app::run(fno_app::Options {
        session: args.session,
        remote: args.remote,
        font: args.font,
        font_size: args.font_size,
        probe: args.probe,
        shot_hold: args.shot_hold,
        mode: args.mode,
        chat: args.chat,
        shot,
    }));
}
