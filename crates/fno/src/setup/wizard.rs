//! The onboarding conversation as a pure module: nineteen screens in a
//! fixed order, three presets as per-screen stop flags, and a proposal
//! list the terminal host applies. No terminal, no subprocess and no
//! clock live here - a scripted prompter drives the same flow in tests,
//! and the terminal host in `wizard_term` supplies the real one.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

use crate::setup_autowire::HARNESS_LIST;
use crate::setup_run::Proposal;

/// One of the three onboarding postures. `slot` indexes the per-screen
/// stop table: the wizard only asks where the posture says to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Aggressive,
    Balanced,
    UserReviewed,
}

impl Preset {
    pub fn slot(self) -> usize {
        match self {
            Preset::Aggressive => 0,
            Preset::Balanced => 1,
            Preset::UserReviewed => 2,
        }
    }

    fn from_slot(slot: usize) -> Preset {
        match slot {
            0 => Preset::Aggressive,
            2 => Preset::UserReviewed,
            _ => Preset::Balanced,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset::Aggressive => "aggressive",
            Preset::Balanced => "balanced",
            Preset::UserReviewed => "user-reviewed",
        }
    }
}

/// One harness found on this machine, and how.
#[derive(Debug, Clone)]
pub struct Found {
    pub name: &'static str,
    pub by: &'static str,
}

/// What the host measured before the flow starts. `env_keys` pairs a
/// harness name with the env var name that carries its key - never the
/// key itself.
#[derive(Debug, Clone)]
pub struct Detect {
    pub markers_present: bool,
    /// The machine's live `auto_merge.enabled`, when its config sets one.
    /// The screens preselect it, so finishing the wizard never flips a
    /// grant the person already made.
    pub auto_merge: Option<bool>,
    pub band: Option<i64>,
    /// Setup runs inside a git repository, so it can register a project.
    pub in_repo: bool,
    pub harnesses: Vec<Found>,
    pub env_keys: Vec<(&'static str, &'static str)>,
    pub models: Vec<String>,
}

impl Detect {
    /// The empty fallback for a host that could not measure anything.
    pub fn fresh() -> Detect {
        Detect {
            markers_present: false,
            auto_merge: None,
            band: None,
            in_repo: false,
            harnesses: Vec::new(),
            env_keys: Vec::new(),
            models: Vec::new(),
        }
    }
}

/// Whether a screen runs for the machine at hand.
#[derive(Debug, Clone, Copy)]
pub enum When {
    Always,
    FreshAndUnpreset,
    Rerun,
    ModelsPending,
    NeedsKey,
    JoinGiven,
    Macos,
}

impl When {
    fn holds(&self, state: &State) -> bool {
        match self {
            When::Always => true,
            When::FreshAndUnpreset => !state.detect.markers_present && state.preset.is_none(),
            When::Rerun => state.detect.markers_present,
            When::ModelsPending => {
                !state.picked_harnesses().is_empty() && !state.answers.contains_key("models")
            }
            When::NeedsKey => {
                !state.answers.contains_key("keys")
                    && state
                        .picked_harnesses()
                        .iter()
                        .any(|h| env_for(&state.detect, h).is_none())
            }
            When::JoinGiven => state.join,
            When::Macos => crate::setup_services::macos(),
        }
    }
}

/// One screen: its id, its name in the app's step list, when it runs, and
/// whether each preset stops to ask on it (aggressive, balanced,
/// user-reviewed).
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    pub id: &'static str,
    pub title: &'static str,
    pub when: When,
    pub stops: [bool; 3],
}

/// The fixed screen order. The wizard never reorders; a false `when`
/// records a skip and moves on.
pub const SCREENS: [Screen; 20] = [
    Screen {
        id: "preflight",
        title: "First look",
        when: When::Always,
        stops: [false, false, false],
    },
    Screen {
        id: "rerun",
        title: "Earlier setup",
        when: When::Rerun,
        stops: [false, true, true],
    },
    Screen {
        id: "preset",
        title: "Merging",
        when: When::FreshAndUnpreset,
        stops: [false, true, true],
    },
    Screen {
        id: "look",
        title: "This machine",
        when: When::Always,
        stops: [false, false, true],
    },
    Screen {
        id: "harnesses",
        title: "Harnesses",
        when: When::Always,
        stops: [false, true, true],
    },
    Screen {
        id: "models",
        title: "Models",
        when: When::ModelsPending,
        stops: [false, false, true],
    },
    Screen {
        id: "keys",
        title: "API keys",
        when: When::NeedsKey,
        stops: [false, true, true],
    },
    Screen {
        id: "github-app",
        title: "GitHub quota",
        when: When::Always,
        stops: [false, true, true],
    },
    Screen {
        id: "budget",
        title: "Worker limit",
        when: When::Always,
        stops: [false, false, true],
    },
    Screen {
        id: "review-merge",
        title: "Review and merge",
        when: When::Always,
        stops: [false, true, true],
    },
    Screen {
        id: "interview",
        title: "Working style",
        when: When::Always,
        stops: [false, false, true],
    },
    Screen {
        id: "services",
        title: "Background",
        when: When::Macos,
        stops: [false, true, true],
    },
    Screen {
        id: "claude-auto-mode",
        title: "Claude Auto Mode",
        when: When::Always,
        stops: [true, true, true],
    },
    Screen {
        id: "usage-report",
        title: "Usage report",
        when: When::Always,
        stops: [true, true, true],
    },
    Screen {
        id: "messaging",
        title: "Chat",
        when: When::Always,
        stops: [false, false, true],
    },
    Screen {
        id: "projects",
        title: "Projects",
        when: When::Always,
        stops: [false, false, true],
    },
    Screen {
        id: "join",
        title: "Profile",
        when: When::JoinGiven,
        stops: [false, true, true],
    },
    Screen {
        id: "review",
        title: "Write changes",
        when: When::Always,
        stops: [false, true, true],
    },
    Screen {
        id: "apply",
        title: "Apply",
        when: When::Always,
        stops: [false, false, false],
    },
    Screen {
        id: "done",
        title: "Done",
        when: When::Always,
        stops: [false, false, false],
    },
];

/// An answer the flow keeps. A secret never lands here - the keys
/// screen stores an env var name or nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Picked(Vec<String>),
    Text(String),
}

/// Everything one run carries. A host restores a mid-run session by
/// building this and driving `step` again.
#[derive(Debug, Clone)]
pub struct State {
    pub preset: Option<Preset>,
    pub join: bool,
    pub detect: Detect,
    pub answers: BTreeMap<&'static str, Answer>,
    pub index: usize,
    pub writes_started: bool,
    pub skip_all: bool,
    /// (screen id, "shown" | "skipped") in walk order, for the report.
    pub screens: Vec<(&'static str, &'static str)>,
    /// The ids of the screens that asked something so far; back walks this
    /// in reverse. A screen that only noted would run through and land the
    /// person where they started.
    pub trail: Vec<&'static str>,
    /// The current screen asked something.
    asked: Cell<bool>,
    /// The person went back to the current screen, so it asks again even
    /// when its answer is in.
    revisit: bool,
    /// (harness, "pass" | "fail:<reason>", milliseconds).
    pub checks: Vec<(&'static str, String, u64)>,
}

impl State {
    pub fn new(preset: Option<Preset>, detect: Detect, join: bool) -> State {
        State {
            preset,
            join,
            detect,
            answers: BTreeMap::new(),
            index: 0,
            writes_started: false,
            skip_all: false,
            screens: Vec::new(),
            trail: Vec::new(),
            asked: Cell::new(false),
            revisit: false,
            checks: Vec::new(),
        }
    }

    /// The harness names the harnesses screen committed.
    pub fn picked_harnesses(&self) -> Vec<String> {
        match self.answers.get("harnesses") {
            Some(Answer::Picked(picked)) => picked.clone(),
            _ => Vec::new(),
        }
    }

    fn answer(&self, id: &str) -> Option<&Answer> {
        self.answers.get(id)
    }

    fn service_picked(&self, id: &str) -> bool {
        matches!(self.answer("services"), Some(Answer::Picked(p)) if p.iter().any(|s| s == id))
    }

    /// Back is live until the review screen says yes to a write.
    pub fn back_allowed(&self) -> bool {
        !self.writes_started
    }
}

/// What one `step` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Forward,
    Back,
    Cancel,
    SkipToDone,
    Done,
}

/// The prompter's reply to a yes/no ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conf {
    Back,
    Cancel,
    Yes,
    No,
}

/// The prompter's reply to a single pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Back,
    Cancel,
    Ok(usize),
}

/// The prompter's reply to a checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ticks {
    Back,
    Cancel,
    Ok(Vec<usize>),
}

/// The prompter's reply to a secret ask. The pure flow never asks for
/// one; the terminal host owns the masked read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hidden {
    Back,
    Cancel,
    Skipped,
    Value(String),
}

/// One probe outcome: how long a check took, or why it failed.
#[derive(Debug, Clone, Copy)]
pub enum Probe {
    Pass { ms: u64 },
    Fail(&'static str),
}

/// The flow's view of the terminal. Every ask names its screen so a
/// script and the report can key on it.
pub trait Prompter {
    fn confirm(&mut self, screen: &'static str, prompt: &str, default: bool) -> Conf;
    /// A confirm with no Enter default, for doors that must never turn on
    /// from a bare Enter: telemetry rides a literal y or n, and Enter
    /// answers nothing until one arrives.
    fn confirm_explicit(&mut self, screen: &'static str, prompt: &str) -> Conf;
    fn select(
        &mut self,
        screen: &'static str,
        prompt: &str,
        options: &[&str],
        default: usize,
    ) -> Pick;
    fn checklist(
        &mut self,
        screen: &'static str,
        prompt: &str,
        options: &[&str],
        defaults: &[usize],
    ) -> Ticks;
    fn secret(&mut self, screen: &'static str, prompt: &str) -> Hidden;
    fn note(&mut self, screen: &'static str, text: &str);
    /// Which step of how many the next question belongs to.
    fn count(&mut self, screen: &'static str, step: usize, of: usize) {
        self.note(screen, &format!("Step {step} of {of}"));
    }
    fn progress(&mut self, screen: &'static str, label: &str);
}

/// The flow's view of the real checks. The terminal host runs them;
/// tests answer with a fixed queue.
pub trait Probes {
    fn harness_check(&mut self, harness: &str) -> Probe;
    fn model_check(&mut self, harness: &str, model: &str) -> Probe;
}

enum Flow<T> {
    Answered(T),
    Back,
    Cancel,
}

enum Outcome {
    Forward,
    Back,
    Cancel,
    SkipToDone,
}

/// The shared confirm loop. A Back honours the latch: once writes have
/// started it says so and asks again.
fn confirm_flow(
    state: &State,
    pr: &mut dyn Prompter,
    screen: &'static str,
    prompt: &str,
    default: bool,
) -> Flow<bool> {
    state.asked.set(true);
    loop {
        match pr.confirm(screen, prompt, default) {
            Conf::Yes => return Flow::Answered(true),
            Conf::No => return Flow::Answered(false),
            Conf::Cancel => return Flow::Cancel,
            Conf::Back => {
                if state.back_allowed() {
                    return Flow::Back;
                }
                pr.note(screen, "Setup already wrote changes. You cannot go back.");
            }
        }
    }
}

/// The shared confirm loop for explicit doors: no Enter default exists, so
/// the only way through is the answer itself.
fn explicit_flow(
    state: &State,
    pr: &mut dyn Prompter,
    screen: &'static str,
    prompt: &str,
) -> Flow<bool> {
    state.asked.set(true);
    loop {
        match pr.confirm_explicit(screen, prompt) {
            Conf::Yes => return Flow::Answered(true),
            Conf::No => return Flow::Answered(false),
            Conf::Cancel => return Flow::Cancel,
            Conf::Back => {
                if state.back_allowed() {
                    return Flow::Back;
                }
                pr.note(screen, "Setup already wrote changes. You cannot go back.");
            }
        }
    }
}

fn pick_flow(
    state: &State,
    pr: &mut dyn Prompter,
    screen: &'static str,
    prompt: &str,
    options: &[&str],
    default: usize,
) -> Flow<usize> {
    state.asked.set(true);
    loop {
        match pr.select(screen, prompt, options, default) {
            Pick::Ok(i) => return Flow::Answered(i),
            Pick::Cancel => return Flow::Cancel,
            Pick::Back => {
                if state.back_allowed() {
                    return Flow::Back;
                }
                pr.note(screen, "Setup already wrote changes. You cannot go back.");
            }
        }
    }
}

fn ticks_flow(
    state: &State,
    pr: &mut dyn Prompter,
    screen: &'static str,
    prompt: &str,
    options: &[&str],
    defaults: &[usize],
) -> Flow<Vec<usize>> {
    state.asked.set(true);
    loop {
        match pr.checklist(screen, prompt, options, defaults) {
            Ticks::Ok(v) => return Flow::Answered(v),
            Ticks::Cancel => return Flow::Cancel,
            Ticks::Back => {
                if state.back_allowed() {
                    return Flow::Back;
                }
                pr.note(screen, "Setup already wrote changes. You cannot go back.");
            }
        }
    }
}

fn slot(state: &State) -> usize {
    state.preset.map(Preset::slot).unwrap_or(1)
}

/// A screen asks the person when its preset stops there. The preset screen
/// always asks, because no preset exists before it answers.
fn asks(screen: &Screen, state: &State) -> bool {
    screen.id == "preset" || screen.stops.get(slot(state)).copied().unwrap_or(false)
}

/// Where one step of the list stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Done,
    Now,
    Ahead,
}

/// One row of the step list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    pub id: &'static str,
    pub title: &'static str,
    pub mark: Mark,
    /// The answer in a few words, once the step is done.
    pub answer: Option<String>,
}

/// The steps that ask the person, in walk order. The list moves when a
/// later answer adds or drops a screen, so it is the list under the answers
/// given so far.
pub fn step_rows(state: &State) -> Vec<StepRow> {
    let shown = |id: &str| {
        let last = state.screens.iter().rev().find(|(s, _)| *s == id);
        last.is_some_and(|(_, mark)| *mark == "shown")
    };
    let mut rows: Vec<StepRow> = Vec::new();
    for (i, screen) in SCREENS.iter().enumerate() {
        if !asks(screen, state) || matches!(screen.id, "apply" | "done") {
            continue;
        }
        let here = i == state.index && (state.revisit || state.trail.last() == Some(&screen.id));
        let mark = if i < state.index {
            if !shown(screen.id) {
                continue;
            }
            Mark::Done
        } else if !here && !screen.when.holds(state) {
            continue;
        } else if rows.iter().any(|r| r.mark == Mark::Now) {
            Mark::Ahead
        } else {
            Mark::Now
        };
        rows.push(StepRow {
            id: screen.id,
            title: screen.title,
            mark,
            answer: (mark == Mark::Done)
                .then(|| answer_text(state, screen.id))
                .flatten(),
        });
    }
    rows
}

/// (this step, all steps) of [`step_rows`].
fn step_counts(state: &State) -> (usize, usize) {
    let rows = step_rows(state);
    let now = rows.iter().position(|r| r.mark == Mark::Now);
    (now.map_or(rows.len(), |i| i + 1), rows.len())
}

/// Whether the GitHub App exchange can still follow the questions: the
/// person said yes, or has not reached that question yet.
pub fn app_exchange_open(state: &State) -> bool {
    match state.answer("github-app") {
        Some(Answer::Yes) => true,
        Some(_) => false,
        None => step_rows(state)
            .iter()
            .any(|r| r.id == "github-app" && r.mark != Mark::Done),
    }
}

/// A choice in two parts: its last sentence stands alone when the choice
/// holds more than one.
pub fn split_choice(choice: &str) -> (&str, Option<&str>) {
    match choice.rsplit_once(". ") {
        Some((head, tail)) => (choice.get(..head.len() + 1).unwrap_or(choice), Some(tail)),
        None => (choice, None),
    }
}

/// A harness by the name people know it by.
pub fn harness_label(name: &str) -> &str {
    let known = HARNESS_LIST.iter().find(|h| h.name == name);
    known.map_or(name, |h| h.label)
}

/// What the person answered on one screen, in a few words. `None` when the
/// screen recorded nothing.
fn answer_text(state: &State, id: &str) -> Option<String> {
    let yes_no = |yes: bool| if yes { "Yes" } else { "No" }.to_string();
    let list = |words: Vec<String>| {
        if words.is_empty() {
            "None".to_string()
        } else {
            words.join(", ")
        }
    };
    let picked = |key: &str| match state.answer(key) {
        Some(Answer::Picked(picked)) => Some(picked.clone()),
        _ => None,
    };
    match id {
        "preset" => {
            let option = PRESET_OPTIONS.get(state.preset?.slot())?;
            Some(split_choice(option).0.to_string())
        }
        "harnesses" => Some(list(
            picked(id)?
                .iter()
                .map(|name| harness_label(name).to_string())
                .collect(),
        )),
        "services" => Some(list(
            SERVICE_IDS
                .iter()
                .zip(SERVICE_LABELS)
                .filter(|(id, _)| state.service_picked(id))
                .map(|(_, label)| label.to_string())
                .collect(),
        )),
        "messaging" => {
            let kinds = picked(id)?;
            Some(list(
                crate::setup_messaging::CHANNELS
                    .iter()
                    .filter(|(kind, _)| kinds.iter().any(|k| k == kind))
                    .map(|(_, label)| label.to_string())
                    .collect(),
            ))
        }
        "review-merge" => {
            let merge = state.answer("merge")? == &Answer::Yes;
            let own = state.answers.contains_key("review");
            Some(format!("{}, {}", yes_no(own), yes_no(merge)))
        }
        "interview" => {
            let mut words = picked("interview-review")?;
            if let Some(Answer::Text(lane)) = state.answer("interview-lane") {
                if !lane.is_empty() {
                    words.insert(0, lane.clone());
                }
            }
            Some(list(words))
        }
        "review" => state.writes_started.then(|| yes_no(true)),
        // The answer is the App id once the exchange stored it.
        "github-app" => Some(yes_no(state.answer(id)? != &Answer::No)),
        _ => Some(match state.answer(id)? {
            Answer::Yes => yes_no(true),
            Answer::No => yes_no(false),
            Answer::Picked(words) => list(words.clone()),
            Answer::Text(text) => text.clone(),
        }),
    }
}

/// Walk one screen. Skipped screens record and fall through in the same
/// call; a shown screen dispatches to its handler.
pub fn step(state: &mut State, pr: &mut dyn Prompter, pb: &mut dyn Probes) -> Next {
    while state.index < SCREENS.len() {
        let screen = SCREENS[state.index];
        if state.revisit || screen.when.holds(state) {
            break;
        }
        state.screens.push((screen.id, "skipped"));
        state.index += 1;
    }
    if state.index >= SCREENS.len() {
        return Next::Done;
    }
    let screen = SCREENS[state.index];
    state.screens.push((screen.id, "shown"));
    state.trail.push(screen.id);
    state.revisit = false;
    state.asked.set(false);
    let stops = screen.stops[slot(state)];
    if asks(&screen, state) && !matches!(screen.id, "apply" | "done") {
        let (n, m) = step_counts(state);
        pr.count(screen.id, n, m);
    }
    let outcome = match screen.id {
        "preflight" => screen_preflight(state, pr),
        "rerun" => screen_rerun(state, pr, stops),
        "preset" => screen_preset(state, pr),
        "look" => screen_look(state, pr, stops),
        "harnesses" => screen_harnesses(state, pr, pb, stops),
        "models" => screen_models(state, pr, pb, stops),
        "keys" => screen_keys(state, pr, stops),
        "github-app" => screen_github_app(state, pr, stops),
        "budget" => screen_budget(state, pr, stops),
        "review-merge" => screen_review_merge(state, pr, stops),
        "interview" => screen_interview(state, pr, stops),
        "services" => screen_services(state, pr, stops),
        "claude-auto-mode" => screen_claude_auto_mode(state, pr),
        "usage-report" => screen_usage_report(state, pr),
        "messaging" => screen_messaging(state, pr, stops),
        "projects" => screen_projects(state, pr, stops),
        "join" => screen_join(state, pr, stops),
        "review" => screen_review(state, pr, stops),
        "apply" => screen_apply(state, pr),
        _ => screen_done(state, pr),
    };
    match outcome {
        Outcome::Forward => {
            if !state.asked.get() {
                state.trail.pop();
            }
            state.index += 1;
            Next::Forward
        }
        Outcome::Back => {
            state.trail.pop();
            // The walk pushes the screen again when it asks again.
            let last = state.trail.pop();
            if let Some(pos) = last.and_then(|id| SCREENS.iter().position(|s| s.id == id)) {
                state.index = pos;
            }
            state.revisit = true;
            Next::Back
        }
        Outcome::Cancel => Next::Cancel,
        Outcome::SkipToDone => Next::SkipToDone,
    }
}

fn screen_preflight(state: &State, pr: &mut dyn Prompter) -> Outcome {
    if state.detect.markers_present {
        pr.note(
            "preflight",
            "This machine has a record of an earlier setup. Setup fills in only what is missing.",
        );
    } else {
        pr.note(
            "preflight",
            "No earlier setup found on this machine. Setup starts now.",
        );
    }
    Outcome::Forward
}

fn screen_rerun(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let options = [
        "Verify and keep",
        "Fill missing only",
        "Review every screen",
        "One section",
    ];
    if !stops {
        state
            .answers
            .insert("rerun", Answer::Text(options[0].into()));
        pr.note(
            "rerun",
            "Setup runs every check again. It keeps each setting that passes.",
        );
        return Outcome::Forward;
    }
    match pick_flow(
        state,
        pr,
        "rerun",
        "How much should this pass redo?",
        &options,
        0,
    ) {
        Flow::Answered(i) => {
            let label = options.get(i).copied().unwrap_or(options[0]);
            state.answers.insert("rerun", Answer::Text(label.into()));
            Outcome::Forward
        }
        Flow::Back => Outcome::Back,
        Flow::Cancel => Outcome::Cancel,
    }
}

/// What each preset says it does, by slot.
const PRESET_OPTIONS: [&str; 3] = [
    "Yes. Agents merge their own PRs once review and CI pass. Setup picks safe answers and asks little.",
    "No. I merge every PR myself. Setup asks the usual questions.",
    "No. I merge every PR myself. Setup asks every question and picks nothing for me.",
];

fn screen_preset(state: &mut State, pr: &mut dyn Prompter) -> Outcome {
    // This screen always asks: an auto-run cannot choose a posture
    // before the posture exists. The `when` gate keeps it off a rerun.
    // The one thing the three postures change for the person is who
    // merges, so the question asks that and each option says what happens.
    let default = match state.preset {
        Some(chosen) => chosen.slot(),
        None if state.detect.auto_merge == Some(true) => 0,
        None => 1,
    };
    match pick_flow(
        state,
        pr,
        "preset",
        "Should agents merge their own PRs once review and CI pass?",
        &PRESET_OPTIONS,
        default,
    ) {
        Flow::Answered(i) => {
            let chosen = Preset::from_slot(i);
            state.preset = Some(chosen);
            state
                .answers
                .insert("preset", Answer::Text(chosen.name().into()));
            Outcome::Forward
        }
        Flow::Back => Outcome::Back,
        Flow::Cancel => Outcome::Cancel,
    }
}

fn screen_look(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    if !stops {
        state.answers.insert("look", Answer::Yes);
        pr.note(
            "look",
            &format!(
                "Setup already looked at this machine. It found {} harness(es).",
                state.detect.harnesses.len()
            ),
        );
        return Outcome::Forward;
    }
    match confirm_flow(state, pr, "look", "May setup look at this machine?", true) {
        Flow::Answered(true) => {
            state.answers.insert("look", Answer::Yes);
            Outcome::Forward
        }
        Flow::Answered(false) => {
            state.detect.band = None;
            state.detect.env_keys.clear();
            state.detect.harnesses.clear();
            state.answers.insert("look", Answer::No);
            pr.note(
                "look",
                "Setup dropped what it measured. It reads nothing more from this machine.",
            );
            Outcome::Forward
        }
        Flow::Back => Outcome::Back,
        Flow::Cancel => Outcome::Cancel,
    }
}

struct Opt {
    name: &'static str,
    label: String,
}

fn env_for(detect: &Detect, harness: &str) -> Option<&'static str> {
    detect
        .env_keys
        .iter()
        .find(|(h, _)| *h == harness)
        .map(|(_, e)| *e)
}

fn harness_options(detect: &Detect) -> Vec<Opt> {
    HARNESS_LIST
        .iter()
        .map(|h| {
            let label = match detect.harnesses.iter().find(|f| f.name == h.name) {
                Some(f) => format!("{} (found {})", h.label, f.by),
                None => format!("{} (not found)", h.label),
            };
            Opt {
                name: h.name,
                label,
            }
        })
        .collect()
}

/// First pass: what the posture would tick. Re-show after a commit:
/// the committed ticks themselves.
fn harness_defaults(state: &State, options: &[Opt]) -> Vec<usize> {
    if let Some(Answer::Picked(picked)) = state.answers.get("harnesses") {
        return options
            .iter()
            .enumerate()
            .filter(|(_, o)| picked.iter().any(|p| p.as_str() == o.name))
            .map(|(i, _)| i)
            .collect();
    }
    options
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            let found = state.detect.harnesses.iter().any(|f| f.name == o.name);
            let keyed = env_for(&state.detect, o.name).is_some();
            match state.preset {
                Some(Preset::Aggressive) => found,
                Some(Preset::UserReviewed) => false,
                Some(Preset::Balanced) | None => found && keyed,
            }
        })
        .map(|(i, _)| i)
        .collect()
}

fn screen_harnesses(
    state: &mut State,
    pr: &mut dyn Prompter,
    pb: &mut dyn Probes,
    stops: bool,
) -> Outcome {
    let mut rejected: Vec<&'static str> = Vec::new();
    let mut force_ask = false;
    loop {
        let options = harness_options(&state.detect);
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        let mut defaults = harness_defaults(state, &options);
        defaults.retain(|i| options.get(*i).is_some_and(|o| !rejected.contains(&o.name)));
        let ask = stops || force_ask;
        let idxs = if !ask {
            defaults
        } else {
            match ticks_flow(
                state,
                pr,
                "harnesses",
                "Which harnesses should footnote use?",
                &labels,
                &defaults,
            ) {
                Flow::Answered(v) => v,
                Flow::Back => return Outcome::Back,
                Flow::Cancel => return Outcome::Cancel,
            }
        };
        let names: Vec<&'static str> = idxs
            .iter()
            .filter_map(|i| options.get(*i).map(|o| o.name))
            .collect();
        // A zero-tick screen is a valid answer: footnote stays read-only
        // and the flow advances.
        if names.is_empty() {
            state
                .answers
                .insert("harnesses", Answer::Picked(Vec::new()));
            pr.note(
                "harnesses",
                "You picked no harness. Footnote stays read-only until you add one.",
            );
            return Outcome::Forward;
        }
        let mut passing: Vec<&'static str> = Vec::new();
        let mut queue: VecDeque<&'static str> = names.iter().copied().collect();
        let mut picked_another = false;
        while let Some(h) = queue.front().copied() {
            match pb.harness_check(h) {
                Probe::Pass { ms } => {
                    state.checks.push((h, "pass".into(), ms));
                    passing.push(h);
                    queue.pop_front();
                }
                Probe::Fail(reason) => {
                    let installed = state.detect.harnesses.iter().any(|f| f.name == h);
                    // An installed harness can fail its check
                    // without being missing: a login prompt or a slow first
                    // launch. Dropping it here would remove a working
                    // harness. Keep it with a note when the failure class is
                    // one the install status vouches for.
                    if installed && (reason.starts_with("auth") || reason.starts_with("timeout")) {
                        state
                            .checks
                            .push((h, format!("pass-with-note:{reason}"), 0));
                        passing.push(h);
                        queue.pop_front();
                        pr.note(
                            "harnesses",
                            &format!(
                                "{h} is installed; its check could not run ({reason}). Setup keeps it and goes on."
                            ),
                        );
                        continue;
                    }
                    state.checks.push((h, format!("fail:{reason}"), 0));
                    let mut opts: Vec<&str> = vec!["Retry", "Pick another", "Skip this one"];
                    if passing.is_empty() {
                        // With nothing passing yet, the person can save
                        // the run and finish later instead.
                        opts.push("Skip for now: save and finish later");
                    }
                    let pick = match pick_flow(
                        state,
                        pr,
                        "harnesses",
                        &format!("{h} check failed ({reason}). What now?"),
                        &opts,
                        0,
                    ) {
                        Flow::Answered(i) => i,
                        Flow::Back => return Outcome::Back,
                        Flow::Cancel => return Outcome::Cancel,
                    };
                    match pick {
                        0 => {} // probe the same harness again
                        1 => {
                            rejected.push(h);
                            picked_another = true;
                            break;
                        }
                        2 => {
                            queue.pop_front();
                        }
                        _ => {
                            state.skip_all = true;
                            return Outcome::SkipToDone;
                        }
                    }
                }
            }
        }
        let picked = Answer::Picked(passing.iter().map(|h| h.to_string()).collect());
        if state.answer("harnesses") != Some(&picked) {
            // Models and keys answer for the harnesses picked before.
            state.answers.remove("models");
            state.answers.remove("keys");
        }
        state.answers.insert("harnesses", picked);
        if picked_another {
            // Never commit the pre-rejection picks; re-ask without the rejected names.
            state.answers.remove("harnesses");
            force_ask = true;
            continue;
        }
        return Outcome::Forward;
    }
}

fn screen_models(
    state: &mut State,
    pr: &mut dyn Prompter,
    pb: &mut dyn Probes,
    stops: bool,
) -> Outcome {
    if state.detect.models.is_empty() {
        state.answers.insert("models", Answer::Picked(Vec::new()));
        pr.note(
            "models",
            "Setup found no model list. Each harness keeps its current model.",
        );
        return Outcome::Forward;
    }
    let mut entries: Vec<String> = Vec::new();
    for h in state.picked_harnesses() {
        let mut opts = state.detect.models.clone();
        opts.push("Leave unchanged".to_string());
        let committed = match state.answers.get("models") {
            Some(Answer::Picked(picked)) => picked
                .iter()
                .filter_map(|e| e.split_once('='))
                .find(|(name, _)| *name == h.as_str())
                .map(|(_, model)| model.to_string()),
            _ => None,
        };
        let default = committed
            .and_then(|m| opts.iter().position(|o| *o == m))
            .unwrap_or(opts.len() - 1);
        let choice = if !stops {
            Some(state.detect.models[0].clone())
        } else {
            let refs: Vec<&str> = opts.iter().map(|o| o.as_str()).collect();
            match pick_flow(
                state,
                pr,
                "models",
                &format!("Default model for {h}"),
                &refs,
                default,
            ) {
                Flow::Answered(i) if i + 1 == opts.len() => None,
                Flow::Answered(i) => opts.get(i).cloned(),
                Flow::Back => return Outcome::Back,
                Flow::Cancel => return Outcome::Cancel,
            }
        };
        let Some(model) = choice else { continue };
        match pb.model_check(&h, &model) {
            Probe::Pass { ms: _ } => entries.push(format!("{h}={model}")),
            Probe::Fail(reason) => pr.note(
                "models",
                &format!("{h} keeps its current model. The check for {model} failed: {reason}"),
            ),
        }
    }
    state.answers.insert("models", Answer::Picked(entries));
    Outcome::Forward
}

fn screen_keys(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let committed: Vec<String> = match state.answers.get("keys") {
        Some(Answer::Picked(picked)) => picked.clone(),
        _ => Vec::new(),
    };
    let mut stored: Vec<String> = Vec::new();
    for h in state.picked_harnesses() {
        let Some(env) = env_for(&state.detect, &h) else {
            pr.note(
                "keys",
                &format!(
                    "Setup found no API key for {h}. Add the key before you apply the changes."
                ),
            );
            continue;
        };
        let keep = if !stops {
            true
        } else {
            let default = if committed.is_empty() {
                true
            } else {
                committed.iter().any(|e| e == env)
            };
            match confirm_flow(
                state,
                pr,
                "keys",
                &format!("Use existing {env} for {h}?"),
                default,
            ) {
                Flow::Answered(true) => true,
                Flow::Answered(false) => false,
                Flow::Back => return Outcome::Back,
                Flow::Cancel => return Outcome::Cancel,
            }
        };
        if keep {
            stored.push(env.to_string());
        }
    }
    state.answers.insert("keys", Answer::Picked(stored));
    Outcome::Forward
}

/// The fleet's own GitHub App through GitHub's manifest flow. The screen
/// only records the intent: the redirect code is a credential and the pure
/// flow never reads one, so the terminal host runs the round-trip after
/// the walk and lands the public App id as the answer the proposal reads.
/// Default off.
fn screen_github_app(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    use crate::setup::github_app_flow;
    if !stops {
        return Outcome::Forward;
    }
    if github_app_flow::configured_app_id().is_some() {
        pr.note(
            "github-app",
            "A fleet GitHub App is already configured (github.app_id). Leaving it as it is.",
        );
        return Outcome::Forward;
    }
    let wants = match confirm_flow(
        state,
        pr,
        "github-app",
        "Give the fleet its own GitHub quota? Creates a GitHub App in your account through GitHub's manifest flow; without it fno keeps using your user token.",
        false,
    ) {
        Flow::Answered(true) => true,
        Flow::Answered(false) => false,
        Flow::Back => return Outcome::Back,
        Flow::Cancel => return Outcome::Cancel,
    };
    state
        .answers
        .insert("github-app", if wants { Answer::Yes } else { Answer::No });
    if wants {
        pr.note(
            "github-app",
            "Good. After the last screen, setup opens GitHub's App creation page and asks for one paste.",
        );
    }
    Outcome::Forward
}

/// How the launcher round-trip ended. `Created` carries the public App id
/// and, when the person pasted one, the installation id to pin; the pem
/// never leaves the flow module and the paste code never enters state.
pub(crate) enum RoundTrip {
    Created {
        app_id: String,
        installation_pin: Option<String>,
    },
    Back,
    Cancel,
    Refused,
}

/// Open the App creation page and ask for the code it hands back. With no
/// `launcher` nothing opens.
pub fn ask_app_code(pr: &mut dyn Prompter, launcher: Option<&std::path::Path>) -> Hidden {
    pr.note(
        "github-app",
        "GitHub's App creation page opens, prefilled for the fleet. Click Create; GitHub bounces to a page whose address bar carries ?code=... and your launcher's state.",
    );
    if let Some(page) = launcher {
        if !crate::setup::github_app_flow::open_in_browser(page) {
            pr.note(
                "github-app",
                &format!(
                    "No browser opened. Open {} in a browser on any machine, then click Create.",
                    page.display()
                ),
            );
        }
    }
    pr.secret(
        "github-app",
        "Paste the code= value from the redirected address bar",
    )
}

/// One launcher round-trip, run by the terminal host after the walk:
/// write the launcher, open it, collect the paste, exchange the code, and
/// store the key. Every refusal notes itself and names what was written;
/// Back and Cancel mean the person stepped away from the paste.
pub(crate) fn github_app_round_trip(pr: &mut dyn Prompter) -> RoundTrip {
    use crate::setup::github_app_flow as flow;
    let nonce = flow::state_nonce();
    let name = flow::app_name();
    let launcher = std::env::temp_dir().join("fno-fleet-app.html");
    if let Err(fault) = flow::write_launcher(&launcher, &nonce, &name) {
        pr.note(
            "github-app",
            &format!("Setup could not write the launcher page, so nothing was written: {fault}"),
        );
        return RoundTrip::Refused;
    }
    let code = match ask_app_code(pr, Some(&launcher)) {
        Hidden::Value(code) => code,
        Hidden::Back => return RoundTrip::Back,
        Hidden::Cancel => return RoundTrip::Cancel,
        Hidden::Skipped => {
            pr.note(
                "github-app",
                "Skipped. Nothing was written; your user token stays the default.",
            );
            return RoundTrip::Refused;
        }
    };
    pr.progress("github-app", "Exchanging the code with GitHub");
    let conversion = match flow::exchange(code.trim()) {
        Ok(conversion) => conversion,
        Err(fault) => {
            pr.note(
                "github-app",
                &format!(
                    "The exchange failed, so nothing was written: {fault}. The App may exist on GitHub; delete it there or rerun setup later."
                ),
            );
            return RoundTrip::Refused;
        }
    };
    let key_path = match flow::default_key_path() {
        Ok(path) => path,
        Err(fault) => {
            pr.note(
                "github-app",
                &format!(
                    "Setup could not resolve the key path, so nothing was written: {fault}. The App exists on GitHub; download its key from the App settings page or rerun setup."
                ),
            );
            return RoundTrip::Refused;
        }
    };
    if let Err(fault) = flow::write_key(&key_path, &conversion.pem) {
        pr.note(
            "github-app",
            &format!(
                "Setup could not write the key, so config is untouched: {fault}. The App exists on GitHub; download its key from the App settings page or rerun setup."
            ),
        );
        return RoundTrip::Refused;
    }
    pr.note(
        "github-app",
        &format!(
            "The App {} is created and its key is stored. Install it on your repos: https://github.com/apps/{}/installations/new - the installation resolves by owner match; a github.app_installation_id pin is optional.",
            conversion.slug, conversion.slug
        ),
    );
    // The optional pin: after installing, the completion URL ends in the
    // installation id. Owner match already works, so a Back, Cancel or
    // empty answer here keeps the created App and skips only the pin.
    let installation_pin = match pr.secret(
        "github-app",
        "Optional: after installing, paste the installation id the install page ends in (Enter skips)",
    ) {
        Hidden::Value(paste) => {
            let paste = paste.trim().to_string();
            if paste.is_empty() {
                None
            } else {
                Some(paste)
            }
        }
        _ => None,
    };
    RoundTrip::Created {
        app_id: conversion.app_id,
        installation_pin,
    }
}

fn screen_budget(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let Some(band) = state.detect.band else {
        state.answers.insert("budget", Answer::No);
        pr.note(
            "budget",
            "Setup could not measure how many workers this machine can run. The current limit stays.",
        );
        return Outcome::Forward;
    };
    let default = match state.answers.get("budget") {
        Some(Answer::No) => false,
        _ => true,
    };
    let apply = if !stops {
        true
    } else {
        match confirm_flow(
            state,
            pr,
            "budget",
            &format!("Live workers on this machine: apply the measured band of {band}?"),
            default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    if apply {
        state
            .answers
            .insert("budget", Answer::Text(band.to_string()));
    } else {
        state.answers.insert("budget", Answer::No);
    }
    Outcome::Forward
}

fn screen_review_merge(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let posture_default = match state.answers.get("review") {
        Some(Answer::Text(t)) => t == "self_review",
        _ => true,
    };
    let posture = if !stops {
        true
    } else {
        match confirm_flow(
            state,
            pr,
            "review-merge",
            "Should each agent review its own code before it opens a PR?",
            posture_default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    let merge_default = match state.answers.get("merge") {
        Some(Answer::Yes) => true,
        Some(Answer::No) => false,
        _ => state
            .detect
            .auto_merge
            .unwrap_or(matches!(state.preset, Some(Preset::Aggressive))),
    };
    let merge = if !stops {
        merge_default
    } else {
        match confirm_flow(
            state,
            pr,
            "review-merge",
            "Merge PRs on their own when review and CI pass?",
            merge_default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    if posture {
        state
            .answers
            .insert("review", Answer::Text("self_review".into()));
    } else {
        // A prior pass may have seeded self_review; leaving it would keep
        // proposing the posture the user just declined.
        state.answers.remove("review");
        pr.note("review-merge", "Your review setting stays as it is.");
    }
    state
        .answers
        .insert("merge", if merge { Answer::Yes } else { Answer::No });
    Outcome::Forward
}

/// The review-lane options the interview offers. The first three are the
/// builtin reviewers the validated writer resolves (config_cli model,
/// BUILTIN_REVIEWERS); a tick past them names the canonical required bot,
/// whose login is the one fno's own schema documents as the built-in
/// default. Free text never enters this screen: the writer refuses an
/// unresolvable reviewer name, so the ask only ever offers known ones.
const REVIEW_LANE_OPTIONS: [&str; 3] = ["code-review", "declare", "chatgpt-codex-connector"];
const REVIEW_BOT_LOGIN: &str = "chatgpt-codex-connector";

/// A list of strings as the config writer reads it: a TOML array literal.
/// The apply pass passes the text to `fno config set`, whose coercion reads
/// the array form first (setup_run `proposal_token`).
fn toml_array(values: &[String]) -> String {
    let items: Vec<String> = values
        .iter()
        .map(|v| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    format!("[{}]", items.join(", "))
}

/// The working-style interview: how the person works, asked once the
/// machine probing is done. Two asks, both pick-based - the pure flow has
/// no free-text prompter method, and the review-lane ask must only offer
/// names the validated writer resolves anyway. Under a preset that does
/// not stop here, the safe defaults apply without a prompt: the first
/// picked harness as the spawn lane, nothing else recorded.
fn screen_interview(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let picked = state.picked_harnesses();
    // A preset that does not stop records the lane only when the run
    // actually picked harnesses; a default naming an unwired CLI is no
    // safe answer.
    let auto_lane = picked.first().cloned().unwrap_or_default();
    let lanes: Vec<String> = if picked.is_empty() {
        let found = state.detect.harnesses.iter();
        found.map(|f| f.name.to_string()).collect()
    } else {
        picked
    };
    let lane = if !stops {
        auto_lane
    } else if lanes.is_empty() {
        pr.note(
            "interview",
            "Setup found no harness, so it sets no default lane. Install one, or let setup look at this machine. Then run `fno config setup run` again.",
        );
        String::new()
    } else {
        let opts: Vec<&str> = lanes.iter().map(|s| s.as_str()).collect();
        let prompt = "Which harness lane should spawned agents default to?";
        let lane_default = state
            .answers
            .get("interview-lane")
            .and_then(|a| match a {
                Answer::Text(t) => lanes.iter().position(|l| l == t),
                _ => None,
            })
            .unwrap_or(0);
        match pick_flow(state, pr, "interview", prompt, &opts, lane_default) {
            Flow::Answered(i) => lanes.get(i).cloned().unwrap_or_default(),
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    state.answers.insert("interview-lane", Answer::Text(lane));

    let review_names = match interview_ticks(
        state,
        pr,
        stops,
        "Which review lane should gate your PRs? (the first two are local reviewer skills; the last is the Codex review bot)",
        &REVIEW_LANE_OPTIONS,
        "interview-review",
    ) {
        Flow::Answered(v) => v,
        Flow::Back => return Outcome::Back,
        Flow::Cancel => return Outcome::Cancel,
    };
    state
        .answers
        .insert("interview-review", Answer::Picked(review_names));

    Outcome::Forward
}

/// One checklist ask of the interview: a non-stopping preset takes the
/// empty default with no prompt, a stopping preset runs the shared ticks
/// loop and maps indices to option names. A re-shown screen offers the
/// committed answer as the default, like every other screen.
fn interview_ticks(
    state: &State,
    pr: &mut dyn Prompter,
    stops: bool,
    prompt: &str,
    options: &[&str],
    answer_key: &'static str,
) -> Flow<Vec<String>> {
    if !stops {
        return Flow::Answered(Vec::new());
    }
    let defaults: Vec<usize> = match state.answers.get(answer_key) {
        Some(Answer::Picked(names)) => options
            .iter()
            .enumerate()
            .filter(|&(_, option)| names.contains(&option.to_string()))
            .map(|(i, _)| i)
            .collect(),
        _ => Vec::new(),
    };
    match ticks_flow(state, pr, "interview", prompt, options, &defaults) {
        Flow::Answered(v) => Flow::Answered(
            v.iter()
                .filter_map(|i| options.get(*i).map(|o| o.to_string()))
                .collect(),
        ),
        Flow::Back => Flow::Back,
        Flow::Cancel => Flow::Cancel,
    }
}

const SERVICE_IDS: [&str; 3] = ["pr-watcher", "auto-heal", "groom-agent"];
const SERVICE_LABELS: [&str; 3] = ["PR watcher", "Auto-heal", "Backlog groom"];

/// First pass: what the posture would tick. Re-show after a commit:
/// the committed ticks themselves.
fn service_defaults(state: &State) -> Vec<usize> {
    if let Some(Answer::Picked(picked)) = state.answers.get("services") {
        return SERVICE_IDS
            .iter()
            .enumerate()
            .filter(|(i, _)| picked.iter().any(|p| p.as_str() == SERVICE_IDS[*i]))
            .map(|(i, _)| i)
            .collect();
    }
    match state.preset {
        Some(Preset::Aggressive) => vec![0, 1, 2],
        Some(Preset::UserReviewed) => Vec::new(),
        Some(Preset::Balanced) | None => vec![0, 2],
    }
}

fn screen_services(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let defaults = service_defaults(state);
    let idxs = if !stops {
        defaults
    } else {
        match ticks_flow(
            state,
            pr,
            "services",
            "Run these in the background?",
            &SERVICE_LABELS,
            &defaults,
        ) {
            Flow::Answered(v) => v,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    let picked: Vec<String> = idxs
        .iter()
        .filter_map(|i| SERVICE_IDS.get(*i))
        .map(|id| id.to_string())
        .collect();
    state.answers.insert("services", Answer::Picked(picked));
    Outcome::Forward
}

fn screen_claude_auto_mode(state: &mut State, pr: &mut dyn Prompter) -> Outcome {
    match confirm_flow(
        state,
        pr,
        "claude-auto-mode",
        "Add Footnote's Auto Mode rules to Claude Code user settings?",
        false,
    ) {
        Flow::Answered(true) => {
            state.answers.insert("claude-auto-mode", Answer::Yes);
            Outcome::Forward
        }
        Flow::Answered(false) => {
            state.answers.insert("claude-auto-mode", Answer::No);
            Outcome::Forward
        }
        Flow::Back => Outcome::Back,
        Flow::Cancel => Outcome::Cancel,
    }
}

/// The opt-in daily usage report. Every preset answers no; a yes here only
/// names `fno doctor telemetry on` as the next step, which shows the report
/// and asks at the terminal before anything is recorded. The ask rides the
/// explicit door: a bare Enter answers nothing, so telemetry never turns on
/// without a literal y.
fn screen_usage_report(state: &mut State, pr: &mut dyn Prompter) -> Outcome {
    match explicit_flow(
        state,
        pr,
        "usage-report",
        "Send fno a daily usage report? Counts and identifiers only; you see the exact report before you say yes.",
    ) {
        Flow::Answered(true) => {
            state.answers.insert("usage-report", Answer::Yes);
            Outcome::Forward
        }
        Flow::Answered(false) => {
            state.answers.insert("usage-report", Answer::No);
            Outcome::Forward
        }
        Flow::Back => Outcome::Back,
        Flow::Cancel => Outcome::Cancel,
    }
}

/// Chat channels for open questions. Every preset ticks none: a channel
/// needs a token only the person can make, so the aggressive pass skips it
/// and the setup at apply asks for each pick's details.
fn screen_messaging(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let labels: Vec<&str> = crate::setup_messaging::CHANNELS
        .iter()
        .map(|(_, label)| *label)
        .collect();
    let defaults: Vec<usize> = match state.answers.get("messaging") {
        Some(Answer::Picked(picked)) => (0..labels.len())
            .filter(|i| {
                picked
                    .iter()
                    .any(|p| p == crate::setup_messaging::CHANNELS[*i].0)
            })
            .collect(),
        _ => Vec::new(),
    };
    let idxs = if !stops {
        defaults
    } else {
        match ticks_flow(
            state,
            pr,
            "messaging",
            "Send open questions to a chat? Pick none to skip.",
            &labels,
            &defaults,
        ) {
            Flow::Answered(v) => v,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    let picked: Vec<String> = idxs
        .iter()
        .filter_map(|i| crate::setup_messaging::CHANNELS.get(*i))
        .map(|(kind, _)| kind.to_string())
        .collect();
    if picked.is_empty() {
        pr.note(
            "messaging",
            &format!(
                "To set up messaging later, run: {}",
                crate::setup_messaging::REENTER
            ),
        );
    }
    state.answers.insert("messaging", Answer::Picked(picked));
    Outcome::Forward
}

fn screen_projects(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    // The project layer answers only inside a git repo: setup must not
    // litter an arbitrary directory with .fno/ - the same gate the batch
    // path applies.
    if !state.detect.in_repo {
        state.answers.insert("projects", Answer::No);
        state.answers.insert("scan", Answer::No);
        pr.note(
            "projects",
            "This folder is not a git repository. Setup skips project registration.",
        );
        return Outcome::Forward;
    }
    let register_default = match state.answers.get("projects") {
        Some(Answer::No) => false,
        _ => true,
    };
    let register = if !stops {
        true
    } else {
        match confirm_flow(
            state,
            pr,
            "projects",
            "Register this repo?",
            register_default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    let scan_default = match state.answers.get("scan") {
        Some(Answer::Yes) => true,
        Some(Answer::No) => false,
        _ => matches!(state.preset, Some(Preset::Aggressive)),
    };
    let scan = if !register {
        false
    } else if !stops {
        scan_default
    } else {
        match confirm_flow(
            state,
            pr,
            "projects",
            "Scan your code folders for more repos?",
            scan_default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    if !register {
        pr.note(
            "projects",
            "Setup does not register this folder. It scans nothing else.",
        );
    }
    state
        .answers
        .insert("projects", if register { Answer::Yes } else { Answer::No });
    state
        .answers
        .insert("scan", if scan { Answer::Yes } else { Answer::No });
    Outcome::Forward
}

fn screen_join(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    pr.note("join", "Nothing has changed yet.");
    for row in pending(state) {
        pr.note("join", &row_line(&row));
    }
    let yes_default = !matches!(state.preset, Some(Preset::UserReviewed));
    let yes = if !stops {
        true
    } else {
        match confirm_flow(
            state,
            pr,
            "join",
            "Proceed with these changes?",
            yes_default,
        ) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    if yes {
        Outcome::Forward
    } else {
        Outcome::Cancel
    }
}

fn screen_review(state: &mut State, pr: &mut dyn Prompter, stops: bool) -> Outcome {
    let rows = pending(state);
    if rows.is_empty() {
        pr.note("review", "Nothing to write. Your config stays as it is.");
        return Outcome::Forward;
    }
    pr.note("review", "Setup writes all lines below in one step.");
    for row in &rows {
        pr.note("review", &row_line(row));
    }
    let yes_default = !matches!(state.preset, Some(Preset::UserReviewed));
    let yes = if !stops {
        true
    } else {
        match confirm_flow(state, pr, "review", "Write these changes?", yes_default) {
            Flow::Answered(true) => true,
            Flow::Answered(false) => false,
            Flow::Back => return Outcome::Back,
            Flow::Cancel => return Outcome::Cancel,
        }
    };
    if yes {
        state.writes_started = true;
        Outcome::Forward
    } else {
        Outcome::Cancel
    }
}

fn screen_apply(state: &State, pr: &mut dyn Prompter) -> Outcome {
    for row in pending(state) {
        pr.progress("apply", &format!("Will apply: {}", row_line(&row)));
    }
    pr.note(
        "apply",
        "Setup now runs each step. It prints one result line per step.",
    );
    Outcome::Forward
}

fn screen_done(state: &State, pr: &mut dyn Prompter) -> Outcome {
    if state.skip_all {
        pr.note(
            "done",
            "No harness passed its check, so setup is not marked finished. Fix the harness, then run: fno do wizard",
        );
    } else {
        pr.note(
            "done",
            "Setup prints a report, the backup path and the next step.",
        );
    }
    Outcome::Forward
}

/// The rows a finished run would write, in the same shape setup run
/// applies. `skip_all` withholds everything - the harness gate never
/// passed. The keys row stores env var names only; a secret value never
/// appears here or anywhere in state.
pub fn pending(state: &State) -> Vec<Proposal> {
    let mut rows = Vec::new();
    if state.skip_all {
        return rows;
    }
    if let Some(Answer::Yes) = state.answers.get("claude-auto-mode") {
        rows.push(Proposal {
            id: "claude-auto-mode",
            key: "autoMode.allow".into(),
            value: "Footnote State Writes + Footnote Role Grants + Footnote Review Attestation"
                .into(),
            scope: "global",
            reason: "the person's explicit approval to add Footnote's Auto Mode rules".into(),
            source: "wizard",
        });
    }
    if let Some(Answer::Yes) = state.answers.get("usage-report") {
        rows.push(Proposal {
            id: "usage-report",
            key: String::new(),
            value: "fno doctor telemetry on".into(),
            scope: "global",
            reason: "the person's yes; the terminal door shows the report and asks once more"
                .into(),
            source: "wizard",
        });
    }
    if let Some(Answer::Text(n)) = state.answers.get("budget") {
        rows.push(Proposal {
            id: "concurrency-band",
            key: "agents.max_live".into(),
            value: n.clone(),
            scope: "global",
            reason: "the measured live-worker band".into(),
            source: "wizard",
        });
    }
    if let Some(Answer::Text(t)) = state.answers.get("review") {
        if t == "self_review" {
            rows.push(Proposal {
                id: "review-merge",
                key: "review.posture".into(),
                value: "self_review".into(),
                scope: "global",
                reason: "the review posture this run chose".into(),
                source: "wizard",
            });
        }
    }
    match state.answers.get("merge") {
        Some(Answer::Yes) => {
            rows.push(Proposal {
                id: "review-merge",
                key: "auto_merge.enabled".into(),
                value: "true".into(),
                scope: "global",
                reason: "merge on green review and CI".into(),
                source: "wizard",
            });
            rows.push(Proposal {
                id: "review-merge",
                key: "auto_merge.grant".into(),
                value: "dispatch".into(),
                scope: "global",
                reason: "the dispatch grant behind auto-merge".into(),
                source: "wizard",
            });
        }
        Some(Answer::No) => {
            // An explicit No must undo an existing auto-merge grant from
            // config or a joined profile: enabled=false gates the grant.
            rows.push(Proposal {
                id: "review-merge",
                key: "auto_merge.enabled".into(),
                value: "false".into(),
                scope: "global",
                reason: "the merge refusal this run recorded".into(),
                source: "wizard",
            });
        }
        _ => {}
    }
    if let Some(Answer::Text(app_id)) = state.answers.get("github-app") {
        rows.push(Proposal {
            id: "github-app",
            key: "github.app_id".into(),
            value: app_id.clone(),
            scope: "global",
            reason: "the fleet App this run created".into(),
            source: "wizard",
        });
    }
    if let Some(Answer::Text(pin)) = state.answers.get("github-app-pin") {
        rows.push(Proposal {
            id: "github-app",
            key: "github.app_installation_id".into(),
            value: pin.clone(),
            scope: "global",
            reason: "the installation id this run pinned".into(),
            source: "wizard",
        });
    }
    // The interview's keyed rows; one nested constructor keeps the
    // struct-literal noise down across the four shapes.
    fn interview_row(key: &str, value: String, reason: &str) -> Proposal {
        Proposal {
            id: "interview",
            key: key.into(),
            value,
            scope: "global",
            reason: reason.into(),
            source: "wizard",
        }
    }
    if let Some(Answer::Text(t)) = state.answers.get("interview-lane") {
        if !t.is_empty() {
            rows.push(interview_row(
                "agents.defaults.provider",
                t.clone(),
                "the default spawn lane this run picked",
            ));
        }
    }
    if let Some(Answer::Picked(picked)) = state.answers.get("interview-review") {
        let reviewers: Vec<String> = picked
            .iter()
            .filter(|n| n.as_str() != REVIEW_BOT_LOGIN)
            .cloned()
            .collect();
        if !reviewers.is_empty() {
            rows.push(interview_row(
                "review.reviewers",
                toml_array(&reviewers),
                "the local review lane this run picked",
            ));
        }
        if picked.iter().any(|n| n.as_str() == REVIEW_BOT_LOGIN) {
            rows.push(interview_row(
                "review.github_apps",
                toml_array(&[REVIEW_BOT_LOGIN.to_string()]),
                "the review bot this run required",
            ));
        }
    }
    if let Some(Answer::Picked(picked)) = state.answers.get("services") {
        for id in picked {
            let (id, key) = match id.as_str() {
                "pr-watcher" => ("pr-watcher", "pr_watch.enabled"),
                "auto-heal" => ("auto-heal", "auto_heal.enabled"),
                "groom-agent" => ("groom-agent", ""),
                _ => continue,
            };
            rows.push(Proposal {
                id,
                key: key.into(),
                value: "true".into(),
                scope: "global",
                reason: "the background service this run picked".into(),
                source: "wizard",
            });
        }
    }
    if let Some(Answer::Picked(picked)) = state.answers.get("messaging") {
        for kind in picked {
            rows.push(Proposal {
                id: "messaging",
                key: String::new(),
                value: kind.clone(),
                scope: "global",
                reason: "the chat channel this run picked; setup asks for its token".into(),
                source: "wizard",
            });
        }
    }
    if let Some(Answer::Yes) = state.answers.get("projects") {
        rows.push(Proposal {
            id: "projects",
            key: String::new(),
            value: String::new(),
            scope: "project",
            reason: "register this checkout".into(),
            source: "wizard",
        });
    }
    rows
}

/// One readable line for a proposed row. A row with a key reads `key = value`;
/// a runner-only row (no key) reads as the sentence for what it does.
pub fn row_line(row: &Proposal) -> String {
    if !row.key.is_empty() {
        return format!("{} = {}", row.key, row.value);
    }
    match row.id {
        "groom-agent" => "Run the backlog groom in the background".to_string(),
        "messaging" => format!("Set up messaging: {}", row.value),
        "projects" => "Register this checkout as a project".to_string(),
        "usage-report" => "Ask about the daily usage report at the terminal".to_string(),
        other => format!("Run the {other} step"),
    }
}

/// Hold every proposed write that would replace a value the config already
/// carries behind one confirm line showing `old -> new`. A "no" (or a
/// cancel) drops the row, so the existing value stays; a row for a key the
/// config does not set yet, or sets to the same value, writes unasked.
pub fn confirm_overwrites(
    pr: &mut dyn Prompter,
    rows: Vec<Proposal>,
    current: &dyn Fn(&str) -> Option<String>,
) -> Vec<Proposal> {
    let mut kept = Vec::with_capacity(rows.len());
    for row in rows {
        let old = if row.scope == "global" {
            current(&row.key).filter(|old| *old != row.value)
        } else {
            None
        };
        let Some(old) = old else {
            kept.push(row);
            continue;
        };
        let prompt = format!("Change {}: {} -> {}?", row.key, old, row.value);
        if matches!(pr.confirm("confirm-changes", &prompt, false), Conf::Yes) {
            kept.push(row);
        } else {
            pr.note("confirm-changes", &format!("Kept {} = {}.", row.key, old));
        }
    }
    kept
}

/// What the skip door writes: the balanced preset's own answers, for every
/// key the config does not set already. A key the config sets stays as it is.
/// The rows carry the `review-merge` id because the apply step picks its runner
/// by id.
pub fn skip_defaults(current: &dyn Fn(&str) -> Option<String>) -> Vec<Proposal> {
    let rows = [
        (
            "auto_merge.enabled",
            "false",
            "the balanced preset leaves auto-merge off",
        ),
        (
            "review.posture",
            "self_review",
            "each agent reviews its own code before a PR opens",
        ),
    ];
    rows.iter()
        .filter(|(key, _, _)| current(key).is_none())
        .map(|(key, value, reason)| Proposal {
            id: "review-merge",
            key: (*key).into(),
            value: (*value).into(),
            scope: "global",
            reason: (*reason).into(),
            source: "wizard",
        })
        .collect()
}

#[cfg(test)]
#[path = "wizard_tests.rs"]
mod wizard_tests;
