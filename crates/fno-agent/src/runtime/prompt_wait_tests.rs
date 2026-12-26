use super::*;
use crate::state::{Lineage, RegistryEntry};

fn waiting_row(short: &str, sid: &str, name: &str) -> ClaudeAgentRow {
    let mut row = ClaudeAgentRow::new(short, Some("blocked")).with_pid(Some(12949));
    row.session_id = Some(sid.into());
    row.name = Some(name.into());
    row.cwd = Some("/work".into());
    row.waiting_for = Some("permission prompt".into());
    row
}

#[test]
fn a_thread_prompt_mails_the_spawner_and_its_lead_once_after_five_minutes() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let (lead, mid, child) = ("aaaa-lead", "bbbb-mid", "30d6ff6a-e15b");
    let row = |sid: &str, parent: Option<&str>, level: Option<u32>| {
        let mut e = RegistryEntry::new(Some(sid.into()), Lineage::unproven("test"));
        e.harness_session_id = Some(sid.into());
        e.name = format!("w-{sid}");
        e.harness = Some("claude".into());
        e.spawned_by_session = parent.map(str::to_string);
        e.role_level = level;
        e
    };
    state::update_registry(&home.registry_json(), |r| {
        r.entries.push(row(lead, None, Some(1)));
        r.entries.push(row(mid, Some(lead), None));
        r.entries.push(row(child, Some(mid), None));
    })
    .unwrap();
    let busy = ClaudeAgentRow::new("ed2495bd", Some("working")).with_pid(Some(1));
    let parked = waiting_row("30d6ff6a", child, "t-recovery-prune");
    let snap = ClaudeAgentsSnapshot::known(vec![busy, parked.clone()]);
    let sent: std::cell::RefCell<Vec<(String, String)>> = Default::default();
    let mut deliver = |argv: &[String], _: &str| {
        sent.borrow_mut().push((argv[7].clone(), argv[8].clone()));
        (0, "accepted-new-turn".into(), String::new())
    };
    let t0 = 1_000_000;
    run_pass_with(&home, t0, &snap, &mut deliver).unwrap();
    run_pass_with(&home, t0 + PARK_AFTER_MS - 1, &snap, &mut deliver).unwrap();
    assert!(sent.borrow().is_empty(), "a fresh prompt is no news");
    let mut lead_down = |argv: &[String], _: &str| {
        if argv[7] == lead {
            (1, String::new(), "transport unavailable".to_string())
        } else {
            deliver(argv, "")
        }
    };
    assert!(run_pass_with(&home, t0 + PARK_AFTER_MS, &snap, &mut lead_down).is_err());
    run_pass_with(&home, t0 + PARK_AFTER_MS, &snap, &mut deliver).unwrap();
    {
        let sent = sent.borrow();
        let to: Vec<&str> = sent.iter().map(|(to, _)| to.as_str()).collect();
        assert_eq!(to, vec![mid, lead], "spawner, then the lead, each once");
        assert!(
            sent[0].1.contains("claude attach 30d6ff6a"),
            "{}",
            sent[0].1
        );
    }
    run_pass_with(&home, t0 + 3 * PARK_AFTER_MS, &snap, &mut deliver).unwrap();
    assert_eq!(sent.borrow().len(), 2, "one notice per wait");
    // The check-in line reads the same first sighting.
    let seen = observe(&home, t0 + PARK_AFTER_MS, &snap).unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0]
        .line(t0 + PARK_AFTER_MS)
        .starts_with("WAITING ON APPROVAL: t-recovery-prune (claude thread 30d6ff6a)"));
    // A partial listing keeps the file; a clean one without the row drops
    // it, so the next prompt counts from its own start.
    let partial = ClaudeAgentsSnapshot::Unknown {
        rows: vec![],
        warnings: vec!["timed out".into()],
    };
    observe(&home, t0, &partial).unwrap();
    assert!(dir(&home).join("30d6ff6a.json").exists());
    observe(&home, t0, &ClaudeAgentsSnapshot::known(vec![])).unwrap();
    assert!(!dir(&home).join("30d6ff6a.json").exists());
    let again = observe(&home, t0 + 9 * PARK_AFTER_MS, &snap).unwrap();
    assert_eq!(again[0].since_ms, t0 + 9 * PARK_AFTER_MS);
    // A dead process keeps its last waitingFor; it is not waiting.
    let mut dead = parked;
    dead.pid = None;
    let live = ClaudeAgentRow::new("ed2495bd", Some("working")).with_pid(Some(1));
    let snap = ClaudeAgentsSnapshot::known(vec![live, dead]);
    assert!(observe(&home, t0, &snap).unwrap().is_empty());
}

#[test]
fn the_notice_names_the_asked_command_its_options_and_the_auto_deny() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let snap = ClaudeAgentsSnapshot::known(vec![waiting_row("30d6ff6a", "sid", "t-probe")]);
    let mut w = observe(&home, 1_000_000, &snap).unwrap().remove(0);
    let screen = "──────\n Bash command\n╌╌╌╌\n rm -rf /w/sub\n╌╌╌╌\n Do you want to proceed?\n ❯ 1. Yes\n   2. No";
    w.menu = crate::thread_dialog::read_menu(screen);
    let text = notice(&w, 1_000_000 + PARK_AFTER_MS);
    assert!(text.contains("'rm -rf /w/sub'"), "{text}");
    assert!(text.contains("1. Yes | 2. No"), "{text}");
    assert!(text.contains("denied at 30m"), "{text}");
    assert!(!text.contains("Nothing answers it"), "{text}");
}

#[test]
fn a_grant_screen_swaps_the_remedy_for_the_missing_grant() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let snap = ClaudeAgentsSnapshot::known(vec![waiting_row("30d6ff6a", "sid", "t-grant-worker")]);
    let mut w = observe(&home, 1_000_000, &snap).unwrap().remove(0);
    assert!(w.line(1_000_000).starts_with("WAITING ON APPROVAL"));
    // The approval line names a person, not an answer command: a worker
    // reading the bell cannot answer someone else's prompt.
    let approval = w.line(1_000_000);
    assert!(!approval.contains("--answer"), "{approval}");
    assert!(
        approval.contains("a person answers at: claude attach"),
        "{approval}"
    );
    w.grants = vec!["Accessibility", "Screen Recording"];
    let line = w.line(1_000_000);
    assert!(
        line.starts_with("WAITING ON GRANT: t-grant-worker"),
        "{line}"
    );
    assert!(
        line.contains("Accessibility and Screen Recording"),
        "{line}"
    );
    assert!(!line.contains("--answer allow_once"), "{line}");
}

struct Rig {
    home: AgentsHome,
    typed: std::cell::RefCell<Vec<String>>,
    outcome: std::cell::RefCell<Option<DenyOutcome>>,
    fp: std::cell::RefCell<String>,
    asleep: std::cell::Cell<bool>,
    sent: std::cell::RefCell<Vec<Vec<String>>>,
    idle: std::cell::Cell<bool>,
    fail_raw: std::cell::Cell<u8>,
    registry_down: std::cell::Cell<bool>,
    _temp: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(temp.path().join("agents"));
        state::update_registry(&home.registry_json(), |r| {
            let mut row = RegistryEntry::new(Some("sid-x".into()), Lineage::unproven("test"));
            row.harness_session_id = Some("sid-x".into());
            row.name = "t-away-worker".into();
            row.harness = Some("claude".into());
            row.node = Some("x-77".into());
            r.entries.push(row);
        })
        .unwrap();
        Rig {
            home,
            typed: Default::default(),
            outcome: Default::default(),
            fp: std::cell::RefCell::new("aa".into()),
            asleep: Default::default(),
            sent: Default::default(),
            idle: std::cell::Cell::new(true),
            fail_raw: Default::default(),
            registry_down: Default::default(),
            _temp: temp,
        }
    }

    fn pass(&self, now: i64) -> Result<(), WaitError> {
        let snap =
            ClaudeAgentsSnapshot::known(vec![waiting_row("30d6ff6a", "sid-x", "t-away-worker")]);
        let mut mail = |argv: &[String], _: &str| {
            self.sent.borrow_mut().push(argv.to_vec());
            if argv.contains(&"--raw".to_string()) && self.fail_raw.get() > 0 {
                self.fail_raw.set(self.fail_raw.get() - 1);
                return (1, String::new(), "lane down".to_string());
            }
            (0, "accepted-new-turn".into(), String::new())
        };
        let at_idle = |_: &str| self.idle.get();
        let registry = |home: &AgentsHome| {
            if self.registry_down.get() {
                return Err(WaitError("registry read failed".to_string()));
            }
            state::load_registry(&home.registry_json()).map_err(|e| WaitError(e.to_string()))
        };
        let asleep = |_: &Waiting, _: i64| self.asleep.get();
        let deny = |short: &str| {
            self.typed.borrow_mut().push(short.to_string());
            self.outcome
                .borrow_mut()
                .take()
                .unwrap_or(DenyOutcome::Typed(None))
        };
        let dialog = |w: &mut Waiting| w.screen_fp = Some(self.fp.borrow().clone());
        run_pass_denying(
            &self.home,
            now,
            &snap,
            &mut mail,
            &Hooks {
                registry: &registry,
                at_idle: &at_idle,
                asleep: &asleep,
                deny: &deny,
                dialog: &dialog,
            },
        )
    }

    fn board_rows(&self) -> usize {
        let store = crate::provider_cap::questions_path(&self.home);
        crate::fleet_task::open_tasks(&store)
            .unwrap()
            .iter()
            .filter(|t| t.key == "prompt denied 30d6ff6a")
            .count()
    }
}

#[test]
fn an_unanswered_prompt_is_denied_after_thirty_minutes_or_at_once_while_away() {
    let day = Rig::new();
    let t0 = 1_000_000;
    day.pass(t0).unwrap();
    day.pass(t0 + DENY_AFTER_MS - 1).unwrap();
    assert!(day.typed.borrow().is_empty(), "a daytime prompt waits");
    day.pass(t0 + DENY_AFTER_MS).unwrap();
    day.pass(t0 + DENY_AFTER_MS + 60_000).unwrap();
    assert_eq!(day.typed.borrow().len(), 1, "one denial per wait");
    assert_eq!(day.board_rows(), 1, "the denied item lands on the board");

    let night = Rig::new();
    night.asleep.set(true);
    night.pass(t0).unwrap();
    assert_eq!(night.typed.borrow().len(), 1, "away holds nothing");
}

#[test]
fn a_prompt_that_cleared_since_the_listing_sends_no_notice() {
    let rig = Rig::new();
    let t0 = 1_000_000;
    rig.pass(t0).unwrap();
    rig.pass(t0 + PARK_AFTER_MS).unwrap();
    // No spawner on this row, so the notice is one fleet task.
    let tasks = || {
        let store = crate::provider_cap::questions_path(&rig.home);
        crate::fleet_task::open_tasks(&store)
            .unwrap()
            .iter()
            .filter(|t| t.key == "prompt wait 30d6ff6a")
            .count()
    };
    assert_eq!(tasks(), 0, "an idle screen is no news");
    rig.idle.set(false);
    rig.pass(t0 + PARK_AFTER_MS + 60_000).unwrap();
    assert_eq!(tasks(), 1, "a screen still parked is news");
}

#[test]
fn a_key_that_reached_the_worker_is_never_typed_twice() {
    let rig = Rig::new();
    rig.asleep.set(true);
    *rig.outcome.borrow_mut() = Some(DenyOutcome::Typed(Some("still showing".into())));
    assert!(rig.pass(1_000_000).is_err(), "the odd screen is reported");
    rig.pass(1_000_000 + 60_000).unwrap();
    assert_eq!(rig.typed.borrow().len(), 1);
    // A key that never left retries.
    let retry = Rig::new();
    retry.asleep.set(true);
    *retry.outcome.borrow_mut() = Some(DenyOutcome::NotTyped("screen changed".into()));
    assert!(retry.pass(1_000_000).is_err());
    retry.pass(1_000_000 + 60_000).unwrap();
    assert_eq!(retry.typed.borrow().len(), 2);
}

#[test]
fn an_identical_re_asked_prompt_is_denied_again() {
    let rig = Rig::new();
    let t0 = 1_000_000;
    rig.pass(t0).unwrap();
    rig.pass(t0 + DENY_AFTER_MS).unwrap();
    rig.pass(t0 + DENY_AFTER_MS + 60_000).unwrap();
    rig.pass(t0 + 2 * DENY_AFTER_MS + 60_000).unwrap();
    assert_eq!(
        rig.typed.borrow().len(),
        2,
        "any sighting after a denial restarts the wait"
    );
}

#[test]
fn a_refusal_that_types_nothing_reports_once_per_prompt() {
    let rig = Rig::new();
    rig.asleep.set(true);
    *rig.outcome.borrow_mut() = Some(DenyOutcome::NotTyped("no deny option".into()));
    assert!(rig.pass(1_000_000).is_err());
    *rig.outcome.borrow_mut() = Some(DenyOutcome::NotTyped("no deny option".into()));
    rig.pass(1_000_000 + 60_000).unwrap();
}

#[test]
fn a_denied_worker_gets_one_raw_follow_up_turn_naming_its_node() {
    let rig = Rig::new();
    rig.asleep.set(true);
    rig.pass(1_000_000).unwrap();
    rig.pass(1_000_000 + 60_000).unwrap();
    let sent = rig.sent.borrow();
    let raw: Vec<&Vec<String>> = sent
        .iter()
        .filter(|a| a.contains(&"--raw".into()))
        .collect();
    assert_eq!(raw.len(), 1, "one follow-up per denial");
    let line = raw.first().and_then(|a| a.last()).unwrap();
    assert!(line.starts_with("/fno:target x-77 "), "{line}");
    assert!(line.contains("route that needs no approval"), "{line}");
    drop(sent);
    // A registry read that fails leaves the follow-up pending, not spent.
    let down = Rig::new();
    down.asleep.set(true);
    down.registry_down.set(true);
    let _ = down.pass(1_000_000);
    assert_eq!(raw_sends(&down), 0, "no node is known, so nothing is typed");
    down.registry_down.set(false);
    let _ = down.pass(1_000_000 + 60_000);
    assert_eq!(
        raw_sends(&down),
        1,
        "the pending follow-up goes once the read works"
    );
}

#[test]
fn the_same_action_denied_twice_for_a_node_gets_no_more_follow_ups_and_one_board_task() {
    let rig = Rig::new();
    rig.asleep.set(true);
    rig.pass(1_000_000).unwrap();
    rig.pass(1_060_000).unwrap();
    rig.pass(1_120_000).unwrap();
    assert_eq!(rig.typed.borrow().len(), 3, "every wait is still denied");
    let raw = rig
        .sent
        .borrow()
        .iter()
        .filter(|a| a.contains(&"--raw".to_string()))
        .count();
    assert_eq!(raw, 1, "only the first denial restarts the worker");
    let store = crate::provider_cap::questions_path(&rig.home);
    let repeats = crate::fleet_task::open_tasks(&store)
        .unwrap()
        .iter()
        .filter(|t| t.key.starts_with("prompt repeated x-77"))
        .count();
    assert_eq!(repeats, 1, "one board task, however many repeats");
}

#[test]
fn the_denial_counter_expires_after_a_day_and_reads_a_damaged_file_as_the_limit() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    assert_eq!(denial_count(&home, "x-1", "fp", 0).unwrap(), 1);
    assert_eq!(denial_count(&home, "x-1", "fp", 60_000).unwrap(), 2);
    assert_eq!(denial_count(&home, "x-1", "other", 60_000).unwrap(), 1);
    let later = REPEAT_WINDOW_MS + 120_000;
    assert_eq!(denial_count(&home, "x-1", "fp", later).unwrap(), 1);
    {
        let temp = tempfile::tempdir().unwrap();
        let home = AgentsHome::at(temp.path().join("agents"));
        let dir = home.root().join("prompt-denials");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x-1.json"), "not json").unwrap();
        assert_eq!(denial_count(&home, "x-1", "fp", 0).unwrap(), REPEAT_DENIALS);
    }
}

fn raw_sends(rig: &Rig) -> usize {
    let raw = "--raw".to_string();
    rig.sent
        .borrow()
        .iter()
        .filter(|a| a.contains(&raw))
        .count()
}

#[test]
fn the_follow_up_waits_for_an_idle_prompt_and_retries_a_failed_send() {
    let rig = Rig::new();
    rig.asleep.set(true);
    rig.idle.set(false);
    rig.pass(1_000_000).unwrap();
    assert_eq!(
        raw_sends(&rig),
        0,
        "a screen that is not idle gets no typed line"
    );
    rig.idle.set(true);
    rig.pass(1_000_000 + 60_000).unwrap();
    assert_eq!(raw_sends(&rig), 1);
    assert_eq!(rig.typed.borrow().len(), 1, "the wait did not restart");
    {
        let rig = Rig::new();
        rig.asleep.set(true);
        rig.fail_raw.set(1);
        assert!(rig.pass(1_000_000).is_err());
        rig.pass(1_000_000 + 60_000).unwrap();
        assert_eq!(raw_sends(&rig), 2, "the second send landed");
        assert_eq!(rig.typed.borrow().len(), 1, "no second denial");
    }
    {
        let rig = Rig::new();
        rig.asleep.set(true);
        rig.idle.set(false);
        *rig.outcome.borrow_mut() = Some(DenyOutcome::Typed(Some("unconfirmed".into())));
        assert!(rig.pass(1_000_000).is_err());
        assert_eq!(raw_sends(&rig), 0, "not idle, so nothing typed");
        rig.idle.set(true);
        let _ = rig.pass(1_000_000 + 60_000);
        assert_eq!(raw_sends(&rig), 1, "idle now, so the one follow-up goes");
    }
}
