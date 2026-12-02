use super::*;
use crate::machine_sample::MachineSample;

fn tmp_home(tag: &str) -> AgentsHome {
    let dir = std::env::temp_dir().join(format!("fno-capacity-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    AgentsHome::at(dir)
}

/// The 2026-10-21 machine: compressor at half of RAM, RAM 85% used,
/// swap 98% full. The headline must read the swapping machine as full.
#[test]
fn the_memory_figure_counts_ram_used_and_swap_not_the_compressor_alone() {
    let page = 16384.0_f64;
    let pages = |gb: f64| (gb * 1024.0 * 1024.0 * 1024.0 / page) as u64;
    let vm_stat = format!(
        "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
             Pages free:                {}.\n\
             Pages active:              {}.\n\
             Pages inactive:            {}.\n\
             Pages speculative:         0.\n\
             Pages wired down:          {}.\n\
             Pages purgeable:           0.\n\
             \"Translation faults\":      123.\n\
             File-backed pages:         {}.\n\
             Pages stored in compressor: {}.\n\
             Pages occupied by compressor: {}.\n",
        pages(2.0),
        pages(20.0),
        pages(6.0),
        pages(6.0),
        pages(5.0),
        pages(90.0),
        pages(48.0),
    );
    let (occupied, _, used) = crate::machine_sample::parse_vm_stat_memory(&vm_stat).unwrap();
    assert!((used - 75.0).abs() < 0.01, "{used}");
    let mut s = MachineSample::default();
    s.total_mem_gb = Some(96.0);
    s.compressor_gb = Some(occupied);
    s.ram_used_gb = Some(81.6);
    s.swap_used_gb = Some(26.5);
    s.swap_total_gb = Some(27.0);
    let m = memory_figure(&s).unwrap();
    assert!((m.compressor_fraction() - 0.5).abs() < 0.01);
    assert_eq!((m.used_fraction * 100.0).round(), 88.0);
}

/// The ceiling comes from CONFIG, not the test: a runner without an
/// agents.max_live in scope takes DEFAULT_MAX_LIVE, and every assert in
/// the AIMD test would read against the wrong ceiling. Pin 23 through
/// FNO_CONFIG under the shared env lock for the test's duration.
fn pin_ceiling_23() -> (std::sync::MutexGuard<'static, ()>, std::path::PathBuf) {
    let lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("fno-capacity-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "[agents]\nmax_live = 23\n").unwrap();
    std::env::set_var("FNO_CONFIG", dir.join("config.toml"));
    (lock, dir)
}

fn drop_ceiling_pin(guard: std::sync::MutexGuard<'static, ()>, dir: &std::path::Path) {
    std::env::remove_var("FNO_CONFIG");
    let _ = std::fs::remove_dir_all(dir);
    drop(guard);
}

#[test]
fn sustained_breach_cuts_and_the_clause_names_both_numbers() {
    let (env_lock, cfg_dir) = pin_ceiling_23();
    let cwd = std::env::temp_dir();
    let now = 1_800_000_000;
    // Natural ticks: the FIRST overload sample arms the clock without
    // cutting, the state file carries it, and the tick past the hold
    // window fires the cut - no pre-seeded timestamps.
    let natural = tmp_home("natural");
    let tick = MachineSample::default();
    let hot = Some(0.9); // over the 0.75 cut band
    let armed = feed(&tick, hot, &cwd, &natural, now).unwrap();
    assert_eq!(armed.effective, 23, "the arming tick does not cut");
    assert_eq!(armed.over_since, Some(now), "the breach clock is persisted");
    let cut = feed(&tick, hot, &cwd, &natural, now + 600).unwrap();
    assert_eq!(cut.effective, 17, "a 25% cut of 23 floors to 17");
    assert_eq!(cut.reason.as_deref(), Some("CPU-bound"));
    let _ = std::fs::remove_dir_all(natural.root());

    let home = tmp_home("cut");
    // Pre-learned cap at the ceiling, breach held the full hold window.
    let state = CapacityState {
        ceiling: 23,
        effective: 23,
        reason: None,
        since: None,
        slots_learned: None,
        over_since: Some(now - 600),
        calm_since: None,
        memory: None,
        accounts: Vec::new(),
        workers_live: None,
        leads_live: None,
        updated_epoch: now - 300,
    };
    write_state(&home, &state).unwrap();
    let cwd = std::env::temp_dir();
    let fed = feed(&tick, hot, &cwd, &home, now).unwrap();
    assert_eq!(fed.effective, 17, "a 25% cut of 23 floors to 17");
    assert_eq!(fed.reason.as_deref(), Some("CPU-bound"));
    let learned = effective(&home, 23, 1);
    assert_eq!(learned.cap, 17);
    assert!(
        learned.clause().contains("effective cap 17 of 23"),
        "{}",
        learned.clause()
    );
    assert!(learned.clause().contains("CPU-bound since"));

    // A machine with no state at all takes the ceiling and says so.
    let bare = tmp_home("fallback");
    let learned = effective(&bare, 23, 1);
    assert_eq!(learned.cap, 23);
    assert!(!learned.known);
    assert_eq!(
        learned.clause(),
        "max_live 23 (effective cap unknown, using ceiling)"
    );
    let _ = std::fs::remove_dir_all(bare.root());
    let _ = std::fs::remove_dir_all(home.root());

    // The decay leg: calm held the full window adds one, a raised cap
    // carries no cut reason, and the ceiling stops the walk.
    let home = tmp_home("decay");
    let now = 1_800_000_000;
    let state = CapacityState {
        ceiling: 23,
        effective: 17,
        reason: Some("CPU-bound".into()),
        since: Some(now - 3600),
        slots_learned: None,
        over_since: None,
        calm_since: Some(now - 900),
        memory: None,
        accounts: Vec::new(),
        workers_live: None,
        leads_live: None,
        updated_epoch: now - 300,
    };
    write_state(&home, &state).unwrap();
    let cwd = std::env::temp_dir();
    // An unreadable share moves nothing: the calm streak stays armed.
    let blind = feed(&tick, None, &cwd, &home, now).unwrap();
    assert_eq!((blind.effective, blind.calm_since), (17, Some(now - 900)));
    let fed = feed(&tick, Some(0.1), &cwd, &home, now).unwrap();
    assert_eq!(fed.effective, 18);
    assert!(fed.reason.is_none(), "a raised cap carries no cut reason");
    // At the ceiling a further calm tick stops, never exceeds.
    let mut at_ceiling = fed.clone();
    at_ceiling.effective = 23;
    at_ceiling.calm_since = Some(now - 900);
    write_state(&home, &at_ceiling).unwrap();
    let fed = feed(&tick, Some(0.1), &cwd, &home, now + 300).unwrap();
    assert_eq!(fed.effective, 23);
    let _ = std::fs::remove_dir_all(home.root());
    drop_ceiling_pin(env_lock, &cfg_dir);
}

#[test]
fn the_floor_binds_the_reader_and_the_cut() {
    let now = 1_800_000_000;
    let learned_five = CapacityState {
        ceiling: 24,
        effective: 5,
        reason: Some("CPU-bound".into()),
        since: Some(now - 60),
        slots_learned: None,
        over_since: None,
        calm_since: None,
        memory: None,
        accounts: Vec::new(),
        workers_live: None,
        leads_live: None,
        updated_epoch: now - 300,
    };
    let home = tmp_home("floor");
    write_state(&home, &learned_five).unwrap();
    // The reader raises the cap before any tick and says why.
    let held = effective(&home, 24, 8);
    assert_eq!((held.cap, held.known), (8, true));
    assert_eq!(
        held.clause(),
        "effective cap 8 of 24 (held at agents.capacity.floor 8, learned 5)"
    );
    // A floor over the ceiling clamps to it; one under the learned cap
    // changes nothing.
    assert_eq!(effective(&home, 24, 40).cap, 24);
    let plain = effective(&home, 24, 1);
    assert_eq!(plain.cap, 5);
    assert!(plain.held.is_none());
    // A native line has no --force, so its slot refusal names the spawn form.
    let mut receipt = serde_json::json!({"reason": "cap"});
    plain.annotate(&mut receipt);
    let native = native_remedy(FLOOR_REMEDY, Some(&receipt));
    assert!(
        native.ends_with("fno agent spawn --force NAME PAYLOAD"),
        "{native}"
    );
    assert_eq!(native_remedy(FLOOR_REMEDY, None), FLOOR_REMEDY);
    let _ = std::fs::remove_dir_all(home.root());

    // A cut stops at the floor and never fires once the cap sits on it.
    let t = CapacityThresholds {
        floor: 8,
        ..Default::default()
    };
    let hot = 0.9;
    let mut ten = learned_five.clone();
    ten.effective = 10;
    ten.over_since = Some(now - 600);
    let cut = step(&ten, hot, &t, now).unwrap();
    assert_eq!(cut.effective, 8, "a 25% cut of 10 is 7; the floor holds 8");
    let mut on_floor = ten.clone();
    on_floor.effective = 8;
    assert_eq!(step(&on_floor, hot, &t, now).unwrap().effective, 8);
    // With no floor key the cut still clamps at 1.
    let mut two = ten.clone();
    two.effective = 2;
    let bare = CapacityThresholds::default();
    assert_eq!(step(&two, hot, &bare, now).unwrap().effective, 1);

    // After the cut is persisted the state's learned cap equals the floor.
    // The reader still names the floor, so a tick never hides it.
    let home = tmp_home("floor-tick");
    write_state(&home, &cut).unwrap();
    let after = effective(&home, 24, 8);
    assert_eq!(after.cap, 8);
    assert_eq!(
        after.clause(),
        "effective cap 8 of 24 (at agents.capacity.floor 8)"
    );
    let _ = std::fs::remove_dir_all(home.root());

    // At the ceiling a refusal still names a step: agents.max_live and --force.
    let at_ceiling = Effective {
        cap: 24,
        ceiling: 24,
        ..Default::default()
    };
    let hint = at_ceiling.slot_hint();
    assert!(
        hint.contains("agents.max_live") && hint.contains("--force"),
        "{hint}"
    );
    let mut receipt = serde_json::json!({"axis": "max_live"});
    at_ceiling.annotate(&mut receipt);
    assert_eq!(receipt["remedy"], MAX_LIVE_REMEDY);

    // max_live 32 with no floor reads 32: a first run seeds at the
    // ceiling, and neither an old seed guess nor a cap that sat at an
    // older ceiling of 24 holds the cap at 24.
    assert_eq!(seed(32, now).effective, 32);
    let home = tmp_home("raised-ceiling");
    let mut at_old = learned_five.clone();
    (at_old.effective, at_old.reason) = (24, None);
    write_state(&home, &at_old).unwrap();
    assert_eq!(effective(&home, 32, 1).cap, 32);
    (at_old.ceiling, at_old.reason) = (32, Some(SEED_REASON.into()));
    write_state(&home, &at_old).unwrap();
    assert_eq!(effective(&home, 32, 1).cap, 32);
    let _ = std::fs::remove_dir_all(home.root());
}
