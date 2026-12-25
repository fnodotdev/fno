//! How a shot puts setup into the state it asks for: the real flow runs with
//! a sample machine and answers itself up to that state, so the words in a
//! frame are always the wizard's own. It runs no check, writes no setting
//! and opens no browser.

use std::path::{Path, PathBuf};

use fno::setup_host::{self, Check, End, Host, Phase, Summary, Way};
use fno::setup_messaging::{self, Http};
use fno::setup_run::{ApplyHost, Landed};
use fno::wizard::{self, Answer, Detect, Found, Pick, Probe, Probes, State};

use super::setup::{AppHost, Event, Reply, Setup};
use super::*;
use crate::setup_page::{Kind, Page, Question};
use crate::SetupShot;

/// The question a shot stops on, by screen and kind.
fn target(shot: SetupShot) -> Option<(&'static str, Kind)> {
    Some(match shot {
        SetupShot::Offer => ("recommended", Kind::Pick),
        SetupShot::Question => ("preset", Kind::Pick),
        SetupShot::Checklist => ("harnesses", Kind::Tick),
        SetupShot::CheckFailed => ("harnesses", Kind::Pick),
        SetupShot::Confirm => ("github-app", Kind::Pick),
        SetupShot::Explicit => ("usage-report", Kind::Pick),
        SetupShot::Review => ("review", Kind::Pick),
        SetupShot::Secret => ("github-app", Kind::Secret),
        SetupShot::Chat => ("messaging", Kind::Secret),
        SetupShot::NoFno
        | SetupShot::Testing
        | SetupShot::Applying
        | SetupShot::Done
        | SetupShot::DoneNeedsYou => return None,
    })
}

/// The sample answer to a question on the way, or `None` on the one the shot
/// wants to show.
pub(super) fn auto(shot: SetupShot, q: &Question) -> Option<Reply> {
    if target(shot) == Some((q.screen, q.kind)) {
        return None;
    }
    let yes = Reply::Pick(0);
    Some(match (q.kind, q.screen) {
        (Kind::Pick, "recommended") => Reply::Pick(1),
        (Kind::Pick, "github-app") => yes,
        (Kind::Pick, "usage-report") if shot == SetupShot::DoneNeedsYou => yes,
        (Kind::Pick, _) => Reply::Pick(q.start.unwrap_or(1)),
        (Kind::Tick, _) => {
            let on = q.ticks.iter().enumerate().filter(|(_, on)| **on);
            Reply::Ticks(on.map(|(i, _)| i).collect())
        }
        (Kind::Line | Kind::Secret, _) => Reply::Text(String::new()),
    })
}

/// A Mac with two agent CLIs and no earlier setup.
pub(super) fn sample_mac() -> Detect {
    let found = |name| Found {
        name,
        by: "on PATH",
    };
    Detect {
        band: Some(6),
        in_repo: true,
        harnesses: vec![found("claude"), found("codex")],
        env_keys: vec![("claude", "ANTHROPIC_API_KEY"), ("codex", "OPENAI_API_KEY")],
        ..Detect::fresh()
    }
}

struct SampleProbes {
    shot: SetupShot,
    say: Box<dyn Fn(Check<'_>)>,
}

/// Hold the flow where it is for the frame. The thread ends with the app.
fn hold() -> ! {
    loop {
        std::thread::park();
    }
}

impl Probes for SampleProbes {
    fn harness_check(&mut self, harness: &str) -> Probe {
        (self.say)(Check::Started {
            harness,
            model: None,
        });
        match self.shot {
            SetupShot::Testing => hold(),
            SetupShot::CheckFailed => Probe::Fail("unknown: the CLI exited with status 1"),
            _ => Probe::Pass { ms: 1 },
        }
    }

    fn model_check(&mut self, _harness: &str, _model: &str) -> Probe {
        Probe::Pass { ms: 1 }
    }
}

/// A network that is not there.
struct NoHttp;

impl Http for NoHttp {
    fn call(
        &mut self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, String)],
        _body: Option<&str>,
    ) -> Option<(u16, String)> {
        None
    }
}

/// Every change the sample answers would make, as rows that are in.
fn sample_rows(state: &State) -> Vec<Landed> {
    let mut rows: Vec<Landed> = wizard::pending(state)
        .iter()
        .filter(|p| p.id != "usage-report")
        .map(|p| Landed::Done(wizard::row_line(p)))
        .collect();
    for cli in ["Claude Code", "Codex CLI"] {
        rows.push(Landed::Done(format!("{cli}: installed")));
    }
    rows
}

fn sample_end(shot: SetupShot, mut landed: Vec<Landed>) -> End {
    if shot == SetupShot::DoneNeedsYou {
        let blocked = |message: &str, fix: &str| Landed::NeedsYou {
            message: message.into(),
            fix: fix.into(),
        };
        landed.push(blocked(
            "usage-report: run `fno doctor telemetry on` to see the exact report and answer at the terminal",
            "run `fno doctor telemetry on` to see the exact report and answer at the terminal",
        ));
        landed.push(blocked(
            "harness-wiring: Antigravity CLI: needs a manual finish",
            "finish the named integration by hand",
        ));
    }
    let files = std::env::var_os("HOME").map(PathBuf::from);
    let files = files.unwrap_or_default().join(".fno/db/sidecar");
    End::Finished(Summary {
        way: Way::Walked,
        landed,
        next: "/fno:target \"<your first feature>\"".into(),
        report_file: files.join("wizard-report.json"),
        answers_file: Some(files.join("wizard-answers.toml")),
        report: serde_json::Value::Null,
    })
}

/// Walk the sample Mac through setup to the state `shot` shows.
fn drive(shot: SetupShot, mut host: AppHost) {
    if setup_host::first_offer(&mut host, "Claude Code, Codex CLI") == Pick::Cancel {
        return;
    }
    let mut state = State::new(None, sample_mac(), false);
    let mut probes = SampleProbes {
        shot,
        say: host.checks(),
    };
    setup_host::walk(&mut host, &mut state, &mut probes);
    match shot {
        SetupShot::Secret => {
            host.phase(Phase::GithubApp);
            wizard::ask_app_code(&mut host, None);
        }
        SetupShot::Chat => {
            host.phase(Phase::Apply { app: Some(true) });
            setup_messaging::step(
                Vec::new(),
                Some(&["telegram"]),
                host.ask().as_mut(),
                &|_| Err(String::new()),
                &mut NoHttp,
                Path::new("/nonexistent"),
            );
        }
        SetupShot::Applying | SetupShot::Done | SetupShot::DoneNeedsYou => {
            let app = Answer::Text("1234567".into());
            state.answers.insert("github-app", app);
            host.phase(Phase::Apply { app: Some(true) });
            let rows = sample_rows(&state);
            if shot == SetupShot::Applying {
                rows.iter().take(6).for_each(|row| host.landed(row));
                host.line("Codex CLI: wiring...");
                hold();
            }
            host.tell(Event::End(sample_end(shot, rows)));
        }
        _ => {}
    }
}

impl Root {
    /// Open setup and let the sample flow run to one state.
    pub(crate) fn shot_setup(&mut self, shot: SetupShot, cx: &mut Context<Self>) {
        let mut setup = if shot == SetupShot::NoFno {
            Setup::new(Page::NoFno)
        } else {
            Setup::new(Page::Working(String::new()))
        };
        setup.shot = Some(shot);
        if shot != SetupShot::NoFno {
            self.run_setup(&mut setup, move |host| drive(shot, host), cx);
        }
        self.setup = Some(setup);
        cx.notify();
    }

    /// Whether the frame shows the state the shot asked for.
    pub(crate) fn setup_shot_ready(&self) -> bool {
        let Some(setup) = &self.setup else {
            return false;
        };
        match (setup.shot, setup.page()) {
            (Some(SetupShot::NoFno), Page::NoFno) => true,
            (Some(SetupShot::Testing), Page::Working(what)) => what.starts_with("Testing"),
            (Some(SetupShot::Applying), Page::Working(what)) => what.ends_with("wiring..."),
            (Some(SetupShot::Done | SetupShot::DoneNeedsYou), Page::Done(_)) => true,
            (Some(shot), Page::Ask(q)) => target(shot) == Some((q.screen, q.kind)),
            _ => false,
        }
    }
}
