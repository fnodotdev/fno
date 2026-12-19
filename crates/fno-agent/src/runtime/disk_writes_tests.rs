use super::*;

fn s(pid: u32, token: u64, bytes: u64, family: &'static str) -> DiskSighting {
    DiskSighting {
        pid,
        start_token: token,
        bytes_written: bytes,
        family,
        program: family.to_string(),
        readable: true,
    }
}

fn unread(pid: u32) -> DiskSighting {
    DiskSighting {
        pid,
        start_token: 0,
        bytes_written: 0,
        family: "other",
        program: String::new(),
        readable: false,
    }
}

/// AC1-HP: the sum-pin. Survivor deltas plus banked exited totals equal
/// each family's total and the sampled total, across a survivor, a
/// mid-window birth, a mid-window death, a token-proven reuse and a
/// token-0 falling-counter reuse.
///
/// Authoring gate: (1) protects the no-double-count attribution invariant;
/// (2) a reuse branch that double-banks the old occupant or folds the new
/// occupant's baseline into a delta breaks the hand-computed totals;
/// (3) no existing coverage, the aggregation is new and owns byte
/// attribution, not the spawn meter's birth counting; (4) no seam, the
/// pure fn is the real boundary the sampler feeds.
#[test]
fn disk_writes_aggregation_sums_survivor_deltas_and_banked_exits() {
    let ticks = vec![
        vec![
            s(100, 7, 1000, "fno"),
            s(300, 11, 5000, "obsidian"),
            s(400, 13, 800, "cargo"),
            s(500, 0, 2000, "other"),
        ],
        vec![
            s(100, 7, 1100, "fno"),
            s(200, 9, 400, "claude"),
            s(300, 11, 5200, "obsidian"),
            s(400, 13, 900, "cargo"),
            s(500, 0, 1500, "other"),
        ],
        vec![
            s(100, 7, 1200, "fno"),
            s(200, 9, 450, "claude"),
            s(400, 99, 100, "cargo"),
            s(500, 0, 1600, "other"),
        ],
    ];
    let agg = disk_writes_aggregation(&ticks);
    let total_of = |name: &str| -> (u64, u64) {
        let fb = agg
            .families
            .get(name)
            .unwrap_or_else(|| panic!("{name} family missing"));
        (fb.survivors, fb.exited)
    };
    assert_eq!(
        total_of("fno"),
        (200, 0),
        "survivor contributes its window delta only"
    );
    assert_eq!(
        total_of("claude"),
        (50, 0),
        "born mid-window, survivor from first sighting"
    );
    assert_eq!(
        total_of("obsidian"),
        (0, 5200),
        "died mid-window, banks its last reading"
    );
    assert_eq!(
        total_of("cargo"),
        (0, 900),
        "token-proven reuse banks the old occupant, the new one starts fresh"
    );
    assert_eq!(
        total_of("other"),
        (100, 2000),
        "falling counter with token 0 falls back to reuse semantics"
    );
    assert_eq!(agg.unreadable_pids, 0);
    assert_eq!(agg.sampled_bytes_total, 8450);
    let family_sum: u64 = agg
        .families
        .values()
        .map(|fb| fb.survivors + fb.exited)
        .sum();
    assert_eq!(
        family_sum, agg.sampled_bytes_total,
        "the sum-pin: families == sampled total"
    );
}

/// AC1-ERR: a pid whose rusage read never succeeds counts once in
/// unreadable_pids and enters no family or total; a family whose only
/// writer died mid-window still reports a nonzero banked total.
///
/// Authoring gate: (1) protects the error attribution contract; (2) a
/// regression that leaks unreadable pids into a family, counts them
/// per-tick, or skips the bank on a dead-only family fails it; (3) no
/// existing coverage, and the contract is distinct from the sum-pin's;
/// (4) no seam, same pure boundary.
#[test]
fn disk_writes_aggregation_banks_dead_only_family_and_counts_unreadable_once() {
    let ticks = vec![
        vec![s(700, 5, 300, "obsidian"), unread(800)],
        vec![s(700, 5, 320, "obsidian"), unread(800)],
        vec![unread(800)],
    ];
    let agg = disk_writes_aggregation(&ticks);
    assert_eq!(
        agg.unreadable_pids, 1,
        "an unreadable pid counts once, not per tick"
    );
    assert_eq!(agg.families.len(), 1, "the unreadable pid enters no family");
    let obsidian = agg
        .families
        .get("obsidian")
        .expect("the dead-only family survives");
    assert_eq!(
        (obsidian.survivors, obsidian.exited),
        (0, 320),
        "banked, never zero"
    );
    assert_eq!(
        agg.sampled_bytes_total, 320,
        "the unreadable pid sits in no total"
    );
}

/// The family buckets name the five write fleets; cargo and rustc stay
/// distinct and the Obsidian match ignores case.
///
/// Authoring gate: (1) protects the bucket names and boundaries the
/// readout prints; (2) a basename or membership change silently mis-files
/// bytes into `other`; (3) the spawn meter's family tests own a different
/// fn with different names and no cargo or Obsidian rows; (4) no seam.
#[test]
fn disk_writes_family_buckets_the_five_write_fleets() {
    let cases: &[(&str, &str)] = &[
        ("/usr/local/bin/fno", "fno"),
        ("fno", "fno"),
        ("claude", "claude"),
        ("cargo", "cargo"),
        (
            "/Applications/Obsidian.app/Contents/MacOS/Obsidian",
            "obsidian",
        ),
        ("/bin/sh -c yes", "other"),
        ("rustc", "other"),
    ];
    for (command, expected) in cases {
        assert_eq!(disk_writes_family(command), *expected, "{command}");
    }
    assert_eq!(
        disk_writes_family("/opt/Obsidian"),
        "obsidian",
        "case-insensitive"
    );
}

/// Authoring gate: (1) protects per-program attribution inside the
/// `other` family, the unattributed bulk of the node's measurement;
/// (2) a program map keyed by pid or one that drops a reused pid's launch
/// breaks the hand-computed bytes and launch counts; (3) the family sum-pin
/// test covers family totals only, not program keys; (4) no seam, pure fn.
#[test]
fn disk_writes_aggregation_attributes_bytes_and_launches_per_program() {
    let mut a = s(10, 1, 100, "other");
    a.program = "git".into();
    let mut b = s(10, 1, 400, "other");
    b.program = "git".into();
    let mut c = s(20, 2, 50, "other");
    c.program = "git".into();
    let mut d = s(30, 3, 70, "other");
    d.program = "git".into();
    let agg = disk_writes_aggregation(&[vec![a, c], vec![b, d]]);
    // pids 10 and 20 ran at tick 0 and are no launch; only pid 30 is.
    assert_eq!(agg.programs.get("git"), Some(&(350, 1)));
    assert_eq!(agg.sampled_bytes_total, 350);
}

#[test]
fn disk_writes_argv0_keeps_a_path_with_spaces_whole() {
    let argv = vec![
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string(),
        "--type=renderer".to_string(),
    ];
    let command = argv.join(" ");
    assert_eq!(
        disk_writes_argv0(Some(&argv), &command),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    );
    assert_eq!(disk_writes_argv0(None, "git status"), "git");
}
