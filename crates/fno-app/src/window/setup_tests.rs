//! First setup's contracts in the window: who opens it, that the app asks
//! what the terminal asks, and what each key may do.

use std::os::unix::net::UnixStream;

use gpui::TestAppContext;

use super::setup_shot::sample_mac;
use super::*;

#[test]
fn setup_opens_only_on_a_mac_that_needs_it() {
    let never = || -> bool { panic!("a window that stands down measures nothing") };
    assert_eq!(opening(true, never, never), Opening::Window);
    assert_eq!(opening(false, || false, never), Opening::Window);
    assert_eq!(opening(false, || true, || true), Opening::Setup);
    assert_eq!(opening(false, || true, || false), Opening::NoFno);
}

struct Pass;

impl wizard::Probes for Pass {
    fn harness_check(&mut self, _harness: &str) -> wizard::Probe {
        wizard::Probe::Pass { ms: 1 }
    }

    fn model_check(&mut self, _harness: &str, _model: &str) -> wizard::Probe {
        wizard::Probe::Pass { ms: 1 }
    }
}

/// One question as a person meets it: screen, prompt, choices, what is
/// picked or ticked at the start.
type Asked = (String, String, Vec<String>, Vec<usize>);

/// Takes every default, as Enter does, and says no where Enter may not
/// answer.
#[derive(Default)]
struct Recorder(Vec<Asked>);

impl Recorder {
    fn note_down(&mut self, screen: &str, prompt: &str, choices: &[&str], start: &[usize]) {
        let row = (screen.into(), prompt.into(), owned(choices), start.to_vec());
        self.0.push(row);
    }
}

impl Prompter for Recorder {
    fn confirm(&mut self, screen: &'static str, prompt: &str, default: bool) -> Conf {
        self.note_down(screen, prompt, &["Yes", "No"], &[usize::from(!default)]);
        if default {
            Conf::Yes
        } else {
            Conf::No
        }
    }

    fn confirm_explicit(&mut self, screen: &'static str, prompt: &str) -> Conf {
        self.note_down(screen, prompt, &["Yes", "No"], &[]);
        Conf::No
    }

    fn select(&mut self, screen: &'static str, prompt: &str, options: &[&str], at: usize) -> Pick {
        self.note_down(screen, prompt, options, &[at]);
        Pick::Ok(at)
    }

    fn checklist(
        &mut self,
        screen: &'static str,
        prompt: &str,
        options: &[&str],
        defaults: &[usize],
    ) -> Ticks {
        self.note_down(screen, prompt, options, defaults);
        Ticks::Ok(defaults.to_vec())
    }

    fn secret(&mut self, _screen: &'static str, _prompt: &str) -> Hidden {
        Hidden::Skipped
    }

    fn note(&mut self, _screen: &'static str, _text: &str) {}
    fn progress(&mut self, _screen: &'static str, _label: &str) {}
}

#[test]
fn the_app_asks_what_the_wizard_asks() {
    for preset in [None, Some(wizard::Preset::UserReviewed)] {
        let mut direct = Recorder::default();
        let mut state = State::new(preset, sample_mac(), false);
        while matches!(
            wizard::step(&mut state, &mut direct, &mut Pass),
            wizard::Next::Forward
        ) {}

        let (mut host, reply, mut events) = AppHost::pipe(Cancel::default());
        let flow = std::thread::spawn(move || {
            let mut state = State::new(preset, sample_mac(), false);
            setup_host::walk(&mut host, &mut state, &mut Pass);
        });
        let mut app: Vec<Asked> = Vec::new();
        while let Some(event) = events.blocking_recv() {
            let Event::Ask(q) = event else { continue };
            let ticked = q.ticks.iter().enumerate().filter(|(_, on)| **on);
            let on: Vec<usize> = ticked.map(|(i, _)| i).collect();
            let (start, answer) = match q.kind {
                Kind::Tick => (on.clone(), Reply::Ticks(on)),
                _ => (
                    q.start.into_iter().collect(),
                    Reply::Pick(q.start.unwrap_or(1)),
                ),
            };
            app.push((q.screen.into(), q.prompt, q.choices, start));
            reply.send(answer).unwrap();
        }
        flow.join().unwrap();
        assert!(app.len() > 6, "the walk asked {} questions", app.len());
        assert_eq!(app, direct.0);
    }
}

fn asks(screen: &'static str, kind: Kind) -> Event {
    let choices = match kind {
        Kind::Pick => vec!["Yes".to_string(), "No".to_string()],
        _ => Vec::new(),
    };
    Event::Ask(Question {
        screen,
        prompt: "A question?".into(),
        kind,
        choices,
        start: None,
        ticks: Vec::new(),
    })
}

#[gpui::test]
fn setup_keys_answer_only_the_question_on_the_page(cx: &mut TestAppContext) {
    let (client, mut server) = UnixStream::pair().unwrap();
    let wait = Duration::from_millis(300);
    server.set_read_timeout(Some(wait)).unwrap();
    let (replies, got) = mpsc::channel();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let metrics = Metrics {
            font: font("Menlo"),
            font_size: px(13.0),
            cell: size(px(8.0), px(16.0)),
        };
        let mut root = Root::unstarted(
            "setup-test".into(),
            MainView::Terminal,
            None,
            HashSet::new(),
            GroupBy::Workspaces,
            None,
            metrics,
            window,
            cx,
        );
        root.link = Some(Link::over(client));
        let mut setup = Setup::new(Page::Working("Looking".into()));
        setup.reply = Some(replies);
        root.setup = Some(setup);
        window.focus(&root.focus, cx);
        root
    });
    let tell = |cx: &mut gpui::VisualTestContext, event: Event| {
        cx.update(|_, cx| root.update(cx, |root, cx| root.setup_event(event, cx)));
        cx.run_until_parked();
    };
    let field = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let field = &root.read(cx).setup.as_ref().unwrap().field;
            (field.shown(), format!("{field:?}"))
        })
    };

    // A secret takes typing and a paste, and shows neither.
    tell(cx, asks("github-app", Kind::Secret));
    cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
    cx.simulate_keystrokes("k 7 cmd-v");
    let (shown, debug) = field(cx);
    assert_eq!(shown, "•".repeat(8));
    assert!(
        !debug.contains("pasted") && !debug.contains("k7"),
        "{debug}"
    );
    cx.simulate_keystrokes("enter");
    assert!(matches!(got.try_recv(), Ok(Reply::Text(text)) if text == "k7pasted"));
    assert_eq!(field(cx).0, "", "a sent secret stays nowhere");

    // Enter answers nothing until a choice is picked.
    tell(cx, asks("usage-report", Kind::Pick));
    cx.simulate_keystrokes("enter");
    assert!(got.try_recv().is_err());
    cx.simulate_keystrokes("2 enter enter");
    assert!(matches!(got.try_recv(), Ok(Reply::Pick(1))));
    assert!(got.try_recv().is_err(), "one question takes one answer");

    // Once the changes are approved, Esc skips the one question and never
    // the writes, and Back is gone.
    tell(cx, Event::Phase(Phase::Apply { app: None }));
    tell(cx, asks("confirm-changes", Kind::Pick));
    cx.simulate_keystrokes("cmd-[");
    assert!(got.try_recv().is_err());
    cx.simulate_keystrokes("escape");
    assert!(matches!(got.try_recv(), Ok(Reply::Cancel)));
    tell(cx, Event::Working("Writing".into()));
    cx.simulate_keystrokes("escape cmd-[");
    assert!(got.try_recv().is_err());
    cx.update(|_, cx| {
        let setup = root.read(cx).setup.as_ref().unwrap();
        assert!(!setup.cancel.is_set(), "the writes go on");
    });

    // The pane behind saw no key.
    while let Ok(msg) = proto::read_msg_sync::<_, ClientMsg>(&mut server) {
        assert!(matches!(msg, ClientMsg::Resize { .. }), "{msg:?}");
    }
}
