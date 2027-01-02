//! Contracts for the pure wizard flow: one scripted prompter drives all
//! four acceptance shapes - the screen order and skips across the three
//! presets, back navigation with its pre-selected answers, the write
//! latch, and the harness gate's retry loop and skip-for-now exit.

use super::*;

use std::collections::VecDeque;

enum Que {
    C(Conf),
    P(Pick),
    T(Ticks),
}

struct Offer {
    screen: &'static str,
    kind: &'static str,
    yes: Option<bool>,
    index: Option<usize>,
    options: usize,
}

struct Script {
    que: VecDeque<Que>,
    offers: Vec<Offer>,
    notes: Vec<String>,
}

impl Script {
    fn auto() -> Script {
        Script {
            que: VecDeque::new(),
            offers: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn queued(items: Vec<Que>) -> Script {
        Script {
            que: items.into(),
            offers: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn confirms(&self, screen: &str) -> Vec<bool> {
        self.offers
            .iter()
            .filter(|o| o.kind == "confirm" && o.screen == screen)
            .map(|o| o.yes.unwrap_or(false))
            .collect()
    }

    /// How many times an explicit door asked. An explicit door has no
    /// default, so a script with no queued answer declines; the count is
    /// the contract (the screen must ask through the door, never through
    /// the defaulted confirm).
    fn explicits(&self, screen: &str) -> usize {
        self.offers
            .iter()
            .filter(|o| o.kind == "explicit" && o.screen == screen)
            .count()
    }

    fn asks(&self) -> usize {
        self.offers.len()
    }
}

impl Prompter for Script {
    fn confirm(&mut self, screen: &'static str, _prompt: &str, default: bool) -> Conf {
        self.offers.push(Offer {
            screen,
            kind: "confirm",
            yes: Some(default),
            index: None,
            options: 0,
        });
        match self.que.pop_front() {
            Some(Que::C(c)) => c,
            Some(_) => panic!("queue mismatch at {screen}: expected a confirm"),
            None => {
                if default {
                    Conf::Yes
                } else {
                    Conf::No
                }
            }
        }
    }

    fn confirm_explicit(&mut self, screen: &'static str, _prompt: &str) -> Conf {
        self.offers.push(Offer {
            screen,
            kind: "explicit",
            yes: None,
            index: None,
            options: 0,
        });
        match self.que.pop_front() {
            Some(Que::C(c)) => c,
            Some(_) => panic!("queue mismatch at {screen}: expected a confirm"),
            // No default to fall back on: an unscripted explicit door
            // declines, which is what a person pressing nothing gets.
            None => Conf::No,
        }
    }

    fn select(
        &mut self,
        screen: &'static str,
        _prompt: &str,
        options: &[&str],
        default: usize,
    ) -> Pick {
        self.offers.push(Offer {
            screen,
            kind: "select",
            yes: None,
            index: Some(default),
            options: options.len(),
        });
        match self.que.pop_front() {
            Some(Que::P(p)) => p,
            Some(_) => panic!("queue mismatch at {screen}: expected a pick"),
            None => Pick::Ok(default),
        }
    }

    fn checklist(
        &mut self,
        screen: &'static str,
        _prompt: &str,
        _options: &[&str],
        defaults: &[usize],
    ) -> Ticks {
        self.offers.push(Offer {
            screen,
            kind: "checklist",
            yes: None,
            index: None,
            options: 0,
        });
        match self.que.pop_front() {
            Some(Que::T(t)) => t,
            Some(_) => panic!("queue mismatch at {screen}: expected ticks"),
            None => Ticks::Ok(defaults.to_vec()),
        }
    }

    fn secret(&mut self, screen: &'static str, _prompt: &str) -> Hidden {
        panic!("the pure flow never reads a secret (asked at {screen})")
    }

    fn note(&mut self, screen: &'static str, text: &str) {
        self.notes.push(format!("{screen}: {text}"));
    }

    fn progress(&mut self, screen: &'static str, label: &str) {
        self.notes.push(format!("{screen}: [step] {label}"));
    }
}

struct FixedProbes {
    que: VecDeque<Probe>,
}

impl Probes for FixedProbes {
    fn harness_check(&mut self, _harness: &str) -> Probe {
        self.que.pop_front().unwrap_or(Probe::Pass { ms: 5 })
    }

    fn model_check(&mut self, _harness: &str, _model: &str) -> Probe {
        self.que.pop_front().unwrap_or(Probe::Pass { ms: 5 })
    }
}

fn fresh_detect() -> Detect {
    Detect {
        markers_present: false,
        auto_merge: None,
        band: Some(4),
        in_repo: true,
        harnesses: vec![
            Found {
                name: "claude",
                by: "on PATH",
            },
            Found {
                name: "codex",
                by: "on PATH",
            },
        ],
        env_keys: vec![("claude", "ANTHROPIC_API_KEY"), ("codex", "OPENAI_API_KEY")],
        models: vec!["model-a".into(), "model-b".into()],
    }
}

fn drive(state: &mut State, pr: &mut Script, pb: &mut FixedProbes) -> Next {
    for _ in 0..200 {
        let next = step(state, pr, pb);
        if matches!(next, Next::Done | Next::Cancel | Next::SkipToDone) {
            return next;
        }
    }
    panic!("the flow did not settle in 200 steps");
}

fn shown(state: &State) -> Vec<&'static str> {
    state
        .screens
        .iter()
        .filter(|(_, mark)| *mark == "shown")
        .map(|(id, _)| *id)
        .collect()
}

fn skipped(state: &State) -> Vec<&'static str> {
    state
        .screens
        .iter()
        .filter(|(_, mark)| *mark == "skipped")
        .map(|(id, _)| *id)
        .collect()
}

#[test]
fn screen_order_and_skips_follow_the_presets() {
    // Balanced with every default accepted: seventeen screens run in
    // order, three skip, and the proposal set is the balanced one.
    let mut state = State::new(None, fresh_detect(), false);
    let mut pr = Script::auto();
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Done);
    // The services screen is itself macOS-only (When::Macos), same as
    // keys and join run only When their own condition holds: off macOS
    // it never shows at all, so it moves from shown into skipped.
    let mut expect_shown = vec![
        "preflight",
        "preset",
        "look",
        "harnesses",
        "models",
        "github-app",
        "budget",
        "review-merge",
        "interview",
    ];
    if crate::setup_services::macos() {
        expect_shown.push("services");
    }
    expect_shown.extend([
        "claude-auto-mode",
        "usage-report",
        "messaging",
        "projects",
        "review",
        "apply",
        "done",
    ]);
    assert_eq!(shown(&state), expect_shown);
    let mut expect_skipped = vec!["rerun", "keys"];
    if !crate::setup_services::macos() {
        expect_skipped.push("services");
    }
    expect_skipped.push("join");
    assert_eq!(skipped(&state), expect_skipped);
    let rows = pending(&state);
    // The services screen has nothing to offer off macOS: it never runs,
    // so these two rows only appear on a macOS runner.
    if crate::setup_services::macos() {
        assert!(rows
            .iter()
            .any(|r| r.id == "pr-watcher" && r.key == "pr_watch.enabled"));
        assert!(rows.iter().any(|r| r.id == "groom-agent"));
    } else {
        assert!(rows
            .iter()
            .all(|r| r.id != "pr-watcher" && r.id != "groom-agent"));
    }
    // The default merge refusal still persists its answer: enabled=false
    // rides the proposal so a later run cannot read a stale true.
    assert!(rows
        .iter()
        .any(|r| r.key == "auto_merge.enabled" && r.value == "false"));
    // The preset pick offers three choices with the middle one defaulted
    // (no live auto-merge grant to preselect); the models screen asks
    // nothing under balanced, so no model pick appears.
    let preset_offer = pr
        .offers
        .iter()
        .find(|o| o.kind == "select" && o.screen == "preset")
        .unwrap();
    assert_eq!(preset_offer.options, 3);
    assert_eq!(preset_offer.index, Some(1));
    assert!(pr
        .offers
        .iter()
        .all(|o| !(o.kind == "select" && o.screen == "models")));

    // User-reviewed: every stop is asked, the review screen offers No by
    // default, the flow ends in Cancel, and no service or auto-merge row
    // exists (the posture row may).
    let mut state = State::new(Some(Preset::UserReviewed), fresh_detect(), false);
    let mut pr = Script::auto();
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Cancel);
    let last = pr.offers.last().unwrap();
    assert_eq!(last.screen, "review");
    assert_eq!(last.kind, "confirm");
    assert_eq!(last.yes, Some(false));
    let rows = pending(&state);
    assert!(rows
        .iter()
        .all(|r| r.id != "pr-watcher" && r.id != "auto-heal" && r.id != "groom-agent"));
    assert!(rows
        .iter()
        .any(|r| r.key == "auto_merge.enabled" && r.value == "false"));
    assert!(rows.iter().any(|r| r.key == "review.posture"));

    // Aggressive still asks before writing Claude Code settings; its other
    // default choices use the full aggressive proposal set.
    let mut state = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    let mut pr = Script::auto();
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Done);
    assert_eq!(pr.asks(), 2, "only the two consents are always asked");
    assert_eq!(pr.confirms("claude-auto-mode"), vec![false]);
    // The usage report rides the explicit door: it asks once, with no
    // Enter default to lean on (x-216a bug 5).
    assert_eq!(pr.explicits("usage-report"), 1);
    assert!(
        pr.confirms("usage-report").is_empty(),
        "the usage report must never ask through the defaulted confirm"
    );
    let rows = pending(&state);
    assert!(rows.iter().all(|r| r.id != "claude-auto-mode"));
    assert!(rows.iter().all(|r| r.id != "usage-report"));
    assert!(rows.iter().any(|r| r.key == "auto_merge.enabled"));
    assert!(rows.iter().any(|r| r.key == "auto_merge.grant"));
    // Same macOS-only gate as the balanced block above: aggressive's
    // defaults pick all three services, but off macOS the screen picks
    // none, so these rows only appear on a macOS runner.
    if crate::setup_services::macos() {
        for id in ["pr-watcher", "auto-heal", "groom-agent"] {
            assert!(rows.iter().any(|r| r.id == id));
        }
    } else {
        for id in ["pr-watcher", "auto-heal", "groom-agent"] {
            assert!(rows.iter().all(|r| r.id != id));
        }
    }
}

#[test]
fn interview_answers_map_to_keyed_proposals() {
    let mut state = State::new(None, fresh_detect(), false);
    state
        .answers
        .insert("interview-lane", Answer::Text("codex".into()));
    state.answers.insert(
        "interview-review",
        Answer::Picked(vec!["code-review".into(), "chatgpt-codex-connector".into()]),
    );
    let rows = pending(&state);
    let interview: Vec<_> = rows.iter().filter(|r| r.id == "interview").collect();
    assert_eq!(interview.len(), 3);
    assert!(interview
        .iter()
        .any(|r| r.key == "agents.defaults.provider" && r.value == "codex"));
    // The reviewer-skill tick and the bot tick split across two keys; the
    // skill list never names the bot login.
    assert!(interview
        .iter()
        .any(|r| r.key == "review.reviewers" && r.value == "[\"code-review\"]"));
    assert!(interview
        .iter()
        .any(|r| r.key == "review.github_apps" && r.value == "[\"chatgpt-codex-connector\"]"));
}

#[test]
fn back_from_claude_auto_mode_skips_every_silent_screen() {
    // Balanced leaves look, budget, and interview silent (their preset
    // slot never stops to ask), so several shown screens sit between the
    // last one that asked and claude-auto-mode. A single Back there must
    // pass every silent one and land on the screen that actually asked:
    // the empty services screen used to leave a Back from the next screen
    // bouncing right back off it.
    let mut state = State::new(Some(Preset::Balanced), fresh_detect(), false);
    let mut q: Vec<Que> = vec![
        Que::T(Ticks::Ok(vec![0, 2])), // harnesses: claude + codex
        Que::C(Conf::No),              // github-app: decline
        Que::C(Conf::Yes),             // review-merge: keep the posture
        Que::C(Conf::Yes),             // review-merge: merge
    ];
    if crate::setup_services::macos() {
        q.push(Que::T(Ticks::Ok(vec![0, 2]))); // services: macOS only
    }
    q.push(Que::C(Conf::Back)); // claude-auto-mode: back
    let mut pr = Script::queued(q);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    let mut next = Next::Forward;
    for _ in 0..200 {
        next = step(&mut state, &mut pr, &mut pb);
        if matches!(
            next,
            Next::Back | Next::Done | Next::Cancel | Next::SkipToDone
        ) {
            break;
        }
    }
    assert_eq!(next, Next::Back, "claude-auto-mode must accept Back");
    // Off macOS the services screen never shows (When::Macos), so the
    // last question before claude-auto-mode is review-merge, past the
    // silent interview screen.
    let expect = if crate::setup_services::macos() {
        "services"
    } else {
        "review-merge"
    };
    assert_eq!(SCREENS.get(state.index).map(|s| s.id), Some(expect));
}

#[test]
fn empty_interview_answers_propose_nothing() {
    let mut state = State::new(None, fresh_detect(), false);
    state
        .answers
        .insert("interview-lane", Answer::Text(String::new()));
    state
        .answers
        .insert("interview-review", Answer::Picked(Vec::new()));
    let rows = pending(&state);
    assert!(rows.iter().all(|r| r.id != "interview"));
}

/// With no harness picked, the lane ask offers what the machine has. On a
/// machine with none, it is skipped and nothing is recorded.
#[test]
fn the_lane_ask_offers_only_harnesses_on_the_machine() {
    let index = SCREENS.iter().position(|screen| screen.id == "interview");
    let bare = Detect {
        harnesses: Vec::new(),
        ..fresh_detect()
    };
    for (detect, lanes, saved) in [(fresh_detect(), Some(2), true), (bare, None, false)] {
        let mut state = State::new(Some(Preset::UserReviewed), detect, false);
        state.index = index.expect("the interview screen");
        let mut pr = Script::auto();
        let mut pb = FixedProbes {
            que: VecDeque::new(),
        };
        assert_eq!(step(&mut state, &mut pr, &mut pb), Next::Forward);
        let offered = pr.offers.iter().find(|o| o.kind == "select");
        assert_eq!(offered.map(|o| o.options), lanes);
        // The review lane is the only other ask.
        assert_eq!(pr.asks(), usize::from(saved) + 1);
        let told = pr.notes.iter().any(|n| n.contains("found no harness"));
        assert_eq!(told, !saved);
        let rows = pending(&state);
        assert_eq!(
            rows.iter().any(|r| r.key == "agents.defaults.provider"),
            saved
        );
    }
}

#[test]
fn consent_screens_need_a_yes_answer_under_every_preset() {
    for id in ["claude-auto-mode", "usage-report"] {
        consent_needs_a_yes(id);
    }
}

fn consent_needs_a_yes(id: &'static str) {
    let index = SCREENS
        .iter()
        .position(|screen| screen.id == id)
        .expect("consent screen");
    assert_eq!(SCREENS[index].stops, [true, true, true]);

    let mut declined = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    declined.index = index;
    let mut pr = Script::auto();
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(step(&mut declined, &mut pr, &mut pb), Next::Forward);
    if id == "usage-report" {
        // The explicit door: it asked once, with no Enter default, and an
        // unscripted run declines (x-216a bug 5).
        assert_eq!(pr.explicits(id), 1);
        assert!(pr.confirms(id).is_empty());
    } else {
        assert_eq!(pr.confirms(id), vec![false]);
    }
    assert!(pending(&declined).iter().all(|row| row.id != id));

    let mut accepted = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    accepted.index = index;
    let mut pr = Script::queued(vec![Que::C(Conf::Yes)]);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(step(&mut accepted, &mut pr, &mut pb), Next::Forward);
    if id == "usage-report" {
        assert_eq!(pr.explicits(id), 1);
        assert!(pr.confirms(id).is_empty());
    } else {
        assert_eq!(pr.confirms(id), vec![false]);
    }
    assert!(pending(&accepted).iter().any(|row| row.id == id));
}

#[test]
fn back_navigation_and_the_write_latch() {
    // A balanced run that goes back twice: once from the interview, once
    // from the review screen. Back steps one screen up the trail, so the
    // interview's back re-asks review-merge; re-shown screens offer the
    // committed answer as the default - the merge ask flips from false to
    // true.
    let mut state = State::new(Some(Preset::UserReviewed), fresh_detect(), false);
    let mut q1: Vec<Que> = vec![
        Que::C(Conf::Yes),             // look: allow
        Que::T(Ticks::Ok(vec![0, 2])), // harnesses: claude + codex
        Que::P(Pick::Ok(2)),           // models: claude keeps its model
        Que::P(Pick::Ok(2)),           // models: codex keeps its model
        Que::C(Conf::No),              // github-app: decline
        Que::C(Conf::Yes),             // budget: apply the band
        Que::C(Conf::Yes),             // review-merge: keep the posture
        Que::C(Conf::Yes),             // review-merge: merge (non-default)
        Que::P(Pick::Ok(0)),           // interview: lane
        Que::T(Ticks::Back),           // interview: review lane, back
        Que::C(Conf::Yes),             // review-merge re-shown: posture
        Que::C(Conf::No),              // review-merge re-shown: merge (offered true now)
        Que::P(Pick::Ok(0)),           // interview re-shown: lane
        Que::T(Ticks::Ok(vec![])),     // review lane, none
    ];
    if crate::setup_services::macos() {
        q1.push(Que::T(Ticks::Ok(vec![0, 2]))); // services: macOS only
    }
    q1.extend(vec![
        Que::C(Conf::No),          // Auto Mode: decline settings write
        Que::C(Conf::No),          // usage report: decline
        Que::T(Ticks::Ok(vec![])), // messaging: none
        Que::C(Conf::Yes),         // projects: register
        Que::C(Conf::No),          // projects: no scan
        Que::C(Conf::Back),        // review: back
        Que::C(Conf::Yes),         // projects again: register
        Que::C(Conf::No),          // projects again: no scan
        Que::C(Conf::Yes),         // review again: write (the latch)
    ]);
    let mut pr = Script::queued(q1);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Done);
    // The merge default reads the committed answer: false first, then
    // true on the re-shown screen. Posture stays true throughout.
    assert_eq!(pr.confirms("review-merge"), vec![true, false, true, true]);
    // Projects re-offers the committed register yes and the committed
    // scan no.
    assert_eq!(pr.confirms("projects"), vec![true, false, true, false]);
    assert!(!state.back_allowed(), "the review yes latched writes");

    // A host restoring a mid-run session: writes already started, so the
    // first back is refused with a note and the screen asks again.
    let mut state = State::new(Some(Preset::UserReviewed), fresh_detect(), false);
    state.writes_started = true;
    let mut q2: Vec<Que> = vec![
        Que::C(Conf::Yes),             // look: allow
        Que::T(Ticks::Back),           // harnesses: refused
        Que::T(Ticks::Ok(vec![0, 2])), // harnesses again
        Que::P(Pick::Ok(2)),           // models: claude
        Que::P(Pick::Ok(2)),           // models: codex
        Que::C(Conf::No),              // github-app: decline
        Que::C(Conf::Yes),             // budget
        Que::C(Conf::Yes),             // posture
        Que::C(Conf::No),              // merge
        Que::P(Pick::Ok(0)),           // interview: lane
        Que::T(Ticks::Ok(vec![])),     // interview: review lane, none
    ];
    if crate::setup_services::macos() {
        q2.push(Que::T(Ticks::Ok(vec![0, 2]))); // services: macOS only
    }
    q2.extend(vec![
        Que::C(Conf::No),          // Auto Mode: decline settings write
        Que::C(Conf::No),          // usage report: decline
        Que::T(Ticks::Ok(vec![])), // messaging: none
        Que::C(Conf::Yes),         // register
        Que::C(Conf::No),          // scan
        Que::C(Conf::Yes),         // review: write
    ]);
    let mut pr = Script::queued(q2);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Done);
    assert_eq!(
        pr.offers
            .iter()
            .filter(|o| o.kind == "checklist" && o.screen == "harnesses")
            .count(),
        2,
        "the refused back re-asked the checklist"
    );
    assert!(pr.notes.iter().any(|n| n.contains("cannot go back")));

    // A declined posture on back clears the stale answer: Yes at
    // review-merge seeds self_review, then Back from the interview
    // re-asks the screen. A No there must clear the seeded answer, so no
    // review.posture proposal is built and the note names the kept
    // posture.
    let mut state = State::new(Some(Preset::UserReviewed), fresh_detect(), false);
    let mut q3: Vec<Que> = vec![
        Que::C(Conf::Yes),             // look: allow
        Que::T(Ticks::Ok(vec![0, 2])), // harnesses: claude + codex
        Que::P(Pick::Ok(2)),           // models: claude keeps its model
        Que::P(Pick::Ok(2)),           // models: codex keeps its model
        Que::C(Conf::No),              // github-app: decline
        Que::C(Conf::Yes),             // budget: apply the band
        Que::C(Conf::Yes),             // review-merge: keep the posture
        Que::C(Conf::Yes),             // review-merge: merge
        Que::P(Pick::Ok(0)),           // interview: lane
        Que::T(Ticks::Back),           // interview: review lane, back
        Que::C(Conf::No),              // review-merge re-shown: decline the posture
        Que::C(Conf::No),              // review-merge re-shown: no merge
        Que::P(Pick::Ok(0)),           // interview re-shown: lane
        Que::T(Ticks::Ok(vec![])),     // review lane, none
    ];
    if crate::setup_services::macos() {
        q3.push(Que::T(Ticks::Ok(vec![0, 2]))); // services: macOS only
    }
    q3.extend(vec![
        Que::C(Conf::No),          // Auto Mode: decline settings write
        Que::C(Conf::No),          // usage report: decline
        Que::T(Ticks::Ok(vec![])), // messaging: none
        Que::C(Conf::Yes),         // projects: register
        Que::C(Conf::No),          // projects: no scan
        Que::C(Conf::Yes),         // review: write (the latch)
    ]);
    let mut pr = Script::queued(q3);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    assert_eq!(drive(&mut state, &mut pr, &mut pb), Next::Done);
    assert!(pr
        .notes
        .iter()
        .any(|n| n.contains("Your review setting stays as it is.")));
    assert!(
        pending(&state).iter().all(|r| r.key != "review.posture"),
        "the declined posture must not stay proposed"
    );
    assert!(pending(&state)
        .iter()
        .any(|r| r.key == "auto_merge.enabled" && r.value == "false"));
}

#[test]
fn skip_and_overwrite_never_touch_a_key_the_config_sets() {
    // Skip proposes only keys the config leaves unset.
    let set = |k: &str| (k == "auto_merge.enabled").then(|| "true".to_string());
    let rows = skip_defaults(&set);
    assert!(rows.iter().all(|r| r.key != "auto_merge.enabled"));
    assert!(rows.iter().any(|r| r.key == "review.posture"));
    assert_eq!(skip_defaults(&|_: &str| None).len(), 2);
    assert!(skip_defaults(&|_: &str| None)
        .iter()
        .all(|r| r.id == "review-merge"));

    // A row that would replace a set value waits behind an old -> new
    // confirm; declining keeps the old value.
    let mut pr = Script::queued(vec![Que::C(Conf::No)]);
    let kept = confirm_overwrites(&mut pr, skip_defaults(&|_: &str| None), &set_all_true);
    assert_eq!(
        kept.len(),
        1,
        "the auto_merge.enabled row was held and declined"
    );
    assert!(pr
        .notes
        .iter()
        .any(|n| n.contains("Kept auto_merge.enabled = true.")));
}

fn set_all_true(key: &str) -> Option<String> {
    (key == "auto_merge.enabled").then(|| "true".to_string())
}

#[test]
fn every_row_reads_as_a_line_a_person_can_follow() {
    let mut state = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    state.answers.insert("projects", Answer::Yes);
    state
        .answers
        .insert("services", Answer::Picked(vec!["groom-agent".into()]));
    for row in pending(&state) {
        let line = row_line(&row);
        assert!(
            !line.trim_start().starts_with('='),
            "a keyless row printed as {line:?}"
        );
    }
}

#[test]
fn the_pin_answer_emits_the_installation_row() {
    let mut state = State::new(Some(Preset::Balanced), fresh_detect(), false);
    state
        .answers
        .insert("github-app", Answer::Text("99".into()));
    state
        .answers
        .insert("github-app-pin", Answer::Text("7".into()));
    let rows = pending(&state);
    assert!(rows
        .iter()
        .any(|r| r.key == "github.app_id" && r.value == "99"));
    assert!(rows
        .iter()
        .any(|r| r.key == "github.app_installation_id" && r.value == "7"));
}

#[test]
fn harness_gate_names_the_reason_and_pick_another_reasks() {
    // x-216a bugs 2 and 3. First run: the claude check fails with an
    // unclassified reason, the gate keeps the reason in its check row,
    // and "Pick another" re-asks the checklist with the stale picks
    // dropped instead of committing them. Then: an auth-shaped failure
    // for an installed harness keeps it with a note.
    let mut state = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    let mut pr = Script::queued(vec![
        Que::P(Pick::Ok(1)), // fail menu: Pick another
        // The checklist lists HARNESS_LIST in order (claude, gemini,
        // codex, ...), not the fixture's detect order, so codex is
        // index 2.
        Que::T(Ticks::Ok(vec![2])), // re-ask: keep codex only
    ]);
    let mut pb = FixedProbes {
        que: vec![Probe::Fail("unknown: kaboom")].into(),
    };
    assert!(matches!(
        screen_harnesses(&mut state, &mut pr, &mut pb, false),
        Outcome::Forward
    ));
    assert_eq!(state.checks[0].1, "fail:unknown: kaboom");
    assert_eq!(state.checks[1].0, "codex");
    assert_eq!(state.checks[1].1, "pass");
    assert_eq!(
        state.answers.get("harnesses"),
        Some(&Answer::Picked(vec!["codex".into()]))
    );
    assert_eq!(
        pr.offers
            .iter()
            .filter(|o| o.kind == "checklist" && o.screen == "harnesses")
            .count(),
        1,
        "pick-another re-asked once, stale picks dropped"
    );
    assert!(pr
        .notes
        .iter()
        .all(|n| !n.contains("You picked no harness")));

    // An auth-shaped failure for an installed harness keeps it.
    let mut state = State::new(Some(Preset::Aggressive), fresh_detect(), false);
    let mut pr = Script::auto();
    let mut pb = FixedProbes {
        que: vec![Probe::Fail("auth: not logged in")].into(),
    };
    assert!(matches!(
        screen_harnesses(&mut state, &mut pr, &mut pb, false),
        Outcome::Forward
    ));
    assert_eq!(state.checks[0].1, "pass-with-note:auth: not logged in");
    assert_eq!(
        state.answers.get("harnesses"),
        Some(&Answer::Picked(vec!["claude".into(), "codex".into()]))
    );
    assert!(pr
        .notes
        .iter()
        .any(|n| n.contains("is installed; its check could not run")));
    assert!(pr
        .offers
        .iter()
        .all(|o| !(o.kind == "select" && o.screen == "harnesses")));
}

#[test]
fn harness_checklist_labels_name_found_and_absent_harnesses() {
    // Detection looked at every known harness, so the checklist names a
    // missing one "not found" instead of the old "not looked for", and a
    // found one by how it was found.
    let state = State::new(None, fresh_detect(), false);
    let options = harness_options(&state.detect);
    let claude = options.iter().find(|o| o.name == "claude").unwrap();
    assert!(
        claude.label.ends_with("(found on PATH)"),
        "claude label reads {:?}",
        claude.label
    );
    let gemini = options.iter().find(|o| o.name == "gemini").unwrap();
    assert!(
        gemini.label.ends_with("(not found)"),
        "gemini label reads {:?}",
        gemini.label
    );
}

/// The step list is what the app draws beside each question, and the count
/// is what the terminal prints. Back must land on the last question asked,
/// past the screens that only noted something.
#[test]
fn the_step_list_matches_the_count_and_back_lands_on_a_question() {
    for screen in &SCREENS {
        assert!(!screen.title.is_empty(), "{} has no title", screen.id);
    }
    for preset in [Preset::Aggressive, Preset::Balanced, Preset::UserReviewed] {
        let mut state = State::new(Some(preset), fresh_detect(), false);
        let mut pr = Script::auto();
        let mut pb = FixedProbes {
            que: VecDeque::new(),
        };
        loop {
            let rows = step_rows(&state);
            let now = rows.iter().find(|r| r.mark == Mark::Now).cloned();
            let asked = pr.asks();
            let end = step(&mut state, &mut pr, &mut pb);
            if let (Some(offer), Some(now)) = (pr.offers.get(asked), now) {
                assert_eq!(offer.screen, now.id, "the list marks the wrong step");
            }
            if end != Next::Forward {
                break;
            }
        }
        let counted = pr.notes.iter().filter(|n| n.contains(": Step ")).count();
        let rows = step_rows(&state);
        assert_eq!(rows.len(), counted, "{preset:?}");
    }

    let mut state = State::new(None, fresh_detect(), false);
    let mut pr = Script::queued(vec![
        Que::P(Pick::Ok(1)),
        Que::T(Ticks::Back),
        Que::P(Pick::Ok(1)),
        Que::T(Ticks::Ok(vec![0, 2])),
    ]);
    let mut pb = FixedProbes {
        que: VecDeque::new(),
    };
    while state.index <= SCREENS.iter().position(|s| s.id == "harnesses").unwrap() {
        step(&mut state, &mut pr, &mut pb);
    }
    let asked: Vec<_> = pr.offers.iter().map(|o| o.screen).collect();
    assert_eq!(asked, ["preset", "harnesses", "preset", "harnesses"]);
    let answers: Vec<_> = step_rows(&state)
        .into_iter()
        .filter(|r| r.mark == Mark::Done)
        .map(|r| (r.title, r.answer.unwrap()))
        .collect();
    assert_eq!(
        answers,
        [
            ("Merging", "No. I merge every PR myself.".to_string()),
            ("Harnesses", "Claude Code, Codex CLI".to_string()),
        ]
    );
}
